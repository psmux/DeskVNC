//! A terminal on a machine only an SSH gateway can reach (issue #154).
//!
//! Two SSH servers run in this process. The machine is asked for by a name
//! that nothing but the gateway knows, so a terminal that dialled it directly,
//! which is what the bug was, cannot pass.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::server::{Auth, ChannelOpenHandle, Config, Handler, Msg, Session};
use russh::{Channel, ChannelId, Pty};
use ssh_core::{MultiplexerKind, SshEvent, SshSession, SshTermOptions, TerminalState};
use ssh_transport::{HostKeyDecision, HostKeyVerifier, SshAuth, SshConfig, SshTunnel};
use tokio::net::{TcpListener, TcpStream};

/// Known to the gateway alone. `.invalid` never resolves (RFC 6761).
const INNER: &str = "inner.invalid";
const INNER_PORT: u16 = 2222;

/// Trusts every key and records whose key it was asked about.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<(String, u16)>>>);

impl HostKeyVerifier for Recorder {
    fn verify(&self, host: &str, port: u16, _: &str, _: &str) -> HostKeyDecision {
        self.0.lock().unwrap().push((host.to_string(), port));
        HostKeyDecision::Trusted
    }
}

/// Either server. `inner` is where the gateway finds [`INNER`]; the machine
/// itself has none.
#[derive(Clone)]
struct Server {
    inner: Option<u16>,
    shells: Arc<AtomicUsize>,
}

impl Handler for Server {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if password == "right" {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        // Dropping the reply refuses the channel.
        if let (Some(inner), INNER, true) = (self.inner, host, port == u32::from(INNER_PORT)) {
            let mut far = TcpStream::connect(("127.0.0.1", inner)).await?;
            reply.accept().await;
            tokio::spawn(async move {
                let mut near = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
            });
        }
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let n = self.shells.fetch_add(1, Ordering::SeqCst) + 1;
        session.data(channel, format!("shell {n}\r\n").into_bytes())
    }

    /// Any keystroke on the machine cuts its connection, as a dropped link
    /// would. On the gateway this is the tunnel's own traffic, left alone.
    async fn data(&mut self, _: ChannelId, _: &[u8], _: &mut Session) -> Result<(), Self::Error> {
        match self.inner {
            Some(_) => Ok(()),
            None => Err(russh::Error::Disconnect),
        }
    }
}

async fn serve(server: Server) -> u16 {
    let key =
        russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519).unwrap();
    let config = Arc::new(Config {
        keys: vec![key],
        auth_rejection_time: Duration::ZERO,
        ..Default::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let (config, server) = (config.clone(), server.clone());
            tokio::spawn(async move {
                if let Ok(running) = russh::server::run_stream(config, socket, server).await {
                    let _ = running.await;
                }
            });
        }
    });
    port
}

fn login(host: &str, port: u16) -> SshConfig {
    let mut cfg = SshConfig::new(host, "me");
    cfg.port = port;
    cfg.auth = SshAuth::Password("right".into());
    cfg
}

/// Read events until the shell has said `wanted`.
async fn output(events: &mut tokio::sync::mpsc::Receiver<SshEvent>, wanted: &str) {
    let mut seen = String::new();
    let reading = async {
        while let Some(event) = events.recv().await {
            match event {
                SshEvent::Output(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                SshEvent::StateChanged(TerminalState::Disconnected { reason, .. }) => {
                    panic!("the session ended: {reason}")
                }
                _ => {}
            }
            if seen.contains(wanted) {
                return;
            }
        }
        panic!("the events stopped");
    };
    tokio::time::timeout(Duration::from_secs(20), reading)
        .await
        .unwrap_or_else(|_| panic!("no {wanted:?} in time"));
}

#[tokio::test]
async fn a_terminal_opens_and_reconnects_through_the_gateway() {
    let shells = Arc::new(AtomicUsize::new(0));
    let inner = serve(Server {
        inner: None,
        shells: shells.clone(),
    })
    .await;
    let gateway = serve(Server {
        inner: Some(inner),
        shells,
    })
    .await;

    let keys = Recorder::default();
    let tunnel = SshTunnel::connect(login("127.0.0.1", gateway), keys.clone())
        .await
        .expect("the gateway signs in");
    let mut options = SshTermOptions::new(login(INNER, INNER_PORT));
    options.multiplexer.kind = MultiplexerKind::None;
    options.via = Some(Arc::new(tunnel));

    let (session, mut events) = SshSession::spawn(options, keys.clone());
    output(&mut events, "shell 1").await;
    assert_eq!(
        *keys.0.lock().unwrap(),
        [
            ("127.0.0.1".to_string(), gateway),
            (INNER.to_string(), INNER_PORT)
        ],
        "each machine's key is decided under its own name"
    );

    // The link drops, and the reconnect has to go the same way round.
    session.input(b"x".to_vec()).await.unwrap();
    output(&mut events, "shell 2").await;
    session.shutdown().await;
}

#[tokio::test]
async fn a_gateway_that_cannot_reach_the_machine_says_so() {
    let gateway = serve(Server {
        inner: None,
        shells: Arc::default(),
    })
    .await;
    let keys = Recorder::default();
    let tunnel = SshTunnel::connect(login("127.0.0.1", gateway), keys.clone())
        .await
        .unwrap();
    let refused = tunnel
        .connect_through(
            &login(INNER, INNER_PORT),
            Arc::new(keys),
            ssh_transport::Keepalive::interactive(),
        )
        .await
        .err()
        .expect("nothing to reach");
    assert!(
        refused
            .to_string()
            .contains(ssh_transport::UNREACHABLE_FROM_GATEWAY),
        "{refused}"
    );
}
