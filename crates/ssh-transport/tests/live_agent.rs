//! Against the SSH agent actually running on this computer: Bitwarden's, on
//! the OpenSSH pipe on Windows or its own socket elsewhere, or whatever
//! `SSH_AUTH_SOCK` names.
//!
//! ```sh
//! cargo test -p ssh-transport --test live_agent -- --ignored --nocapture --test-threads=1
//! ```
//!
//! No SSH server is needed: the test runs one, in-process, on loopback,
//! built on the same russh. It takes any key whose signature checks out and
//! writes down which key and which signature algorithm it saw. So a pass
//! means the whole chain worked for real: DeskVNC found the agent without
//! being told where it is, the agent signed (Bitwarden may ask you to
//! authorize the key first), and the signature verified.
//!
//! Ignored by default: CI has no agent, and Bitwarden may bring its window
//! forward. Nothing secret exists on this path to print; the public key's
//! fingerprint and algorithm are.

use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use russh::keys::ssh_key::{self, HashAlg};
use russh::server::{Auth, Handler, VerifiedPublicKey};
use russh::{MethodKind, MethodSet};
use ssh_transport::{connect_and_authenticate, HostKeyDecision, SshAuth, SshConfig};

/// What the server saw: the signature algorithm and the key's fingerprint.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// A server that accepts a verified signature from any key whose algorithm
/// `accept` allows, and refuses the rest.
struct Recorder {
    seen: Seen,
    accept: fn(&ssh_key::Algorithm) -> bool,
}

impl Handler for Recorder {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let fingerprint = key.public_key.fingerprint(HashAlg::Sha256).to_string();
        self.seen
            .lock()
            .push((key.algorithm.to_string(), fingerprint));
        Ok(if (self.accept)(key.algorithm) {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }
}

/// Start the server for one connection; returns its port and what it saw.
async fn serve_once(accept: fn(&ssh_key::Algorithm) -> bool) -> (u16, Seen) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let handler = Recorder {
        seen: seen.clone(),
        accept,
    };
    let host_key =
        russh::keys::PrivateKey::from(ssh_key::private::Ed25519Keypair::from_seed(&[42u8; 32]));
    let config = Arc::new(russh::server::Config {
        keys: vec![host_key],
        methods: MethodSet::from(&[MethodKind::PublicKey][..]),
        auth_rejection_time: Duration::from_millis(10),
        auth_rejection_time_initial: Some(Duration::from_millis(0)),
        ..Default::default()
    });
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            if let Ok(session) = russh::server::run_stream(config, stream, handler).await {
                let _ = session.await;
            }
        }
    });
    (port, seen)
}

fn config(port: u16) -> SshConfig {
    SshConfig {
        host: "127.0.0.1".into(),
        port,
        username: "deskvnc-live".into(),
        auth: SshAuth::Agent,
        // Bitwarden can wait a minute for an unlock and another for the
        // approval; the transport has its own limits for each.
        connect_timeout_ms: 15_000,
    }
}

/// The server's key is one this test made up; trusting it is the point.
fn trust_all() -> Arc<dyn ssh_transport::HostKeyVerifier + Send + Sync> {
    Arc::new(|_: &str, _: u16, _: &str, _: &str| HostKeyDecision::Trusted)
}

/// The pipe DeskVNC asks first on Windows: the one `SSH_AUTH_SOCK` names
/// when it names a pipe, and otherwise the stock OpenSSH one (Bitwarden's,
/// when it owns it).
#[cfg(windows)]
fn first_pipe() -> String {
    std::env::var("SSH_AUTH_SOCK")
        .ok()
        .map(|value| value.replace('/', "\\"))
        .filter(|value| value.to_ascii_lowercase().starts_with(r"\\.\pipe\"))
        .unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".to_string())
}

/// What the agent DeskVNC would ask first holds, read directly with russh,
/// for comparing with what signed. Windows only: elsewhere the list would
/// need the module's private discovery.
#[cfg(windows)]
async fn openssh_pipe_holds() -> Option<Vec<(String, String)>> {
    use russh::keys::agent::client::AgentClient;
    let pipe = first_pipe();
    eprintln!("asking {pipe}");
    let mut agent = AgentClient::connect_named_pipe(&pipe).await.ok()?;
    let ids = tokio::time::timeout(Duration::from_secs(75), agent.request_identities())
        .await
        .ok()?
        .ok()?;
    Some(
        ids.iter()
            .map(|id| {
                let key = id.public_key();
                (
                    key.algorithm().to_string(),
                    key.fingerprint(HashAlg::Sha256).to_string(),
                )
            })
            .collect(),
    )
}

#[tokio::test]
#[ignore = "talks to the real SSH agent; Bitwarden may ask to authorize"]
async fn live_agent_signs_in_through_whatever_agent_is_here() {
    #[cfg(windows)]
    {
        match openssh_pipe_holds().await {
            Some(keys) => {
                eprintln!("the OpenSSH agent pipe holds {} key(s):", keys.len());
                for (algorithm, fingerprint) in &keys {
                    eprintln!("  {algorithm} {fingerprint}");
                }
                if keys.is_empty() {
                    eprintln!("skipping: the agent holds no keys (or its vault is locked)");
                    return;
                }
            }
            None => eprintln!("the OpenSSH agent pipe did not list keys"),
        }
    }

    let (port, seen) = serve_once(|_| true).await;
    let outcome = connect_and_authenticate(&config(port), trust_all()).await;
    let seen = seen.lock().clone();
    eprintln!("the server verified {} signature(s):", seen.len());
    for (algorithm, fingerprint) in &seen {
        eprintln!("  {algorithm} {fingerprint}");
    }
    match outcome {
        Ok(_) => eprintln!("signed in"),
        Err(e) => panic!("the agent sign in failed: {e}"),
    }
    assert!(!seen.is_empty());
    #[cfg(windows)]
    if let Some(keys) = openssh_pipe_holds().await {
        assert!(
            keys.iter().any(|(_, f)| f == &seen.last().unwrap().1),
            "the key that signed is not one the first agent holds"
        );
        eprintln!("the key that signed is held by the agent DeskVNC asks first");
    }
}

/// An RSA key from the agent signs with SHA-2. Skipped when the agent holds
/// no RSA key; the server takes only RSA, so every other key is refused first.
#[tokio::test]
#[ignore = "talks to the real SSH agent; Bitwarden may ask to authorize"]
async fn live_agent_rsa_key_signs_with_sha2() {
    #[cfg(windows)]
    {
        let Some(keys) = openssh_pipe_holds().await else {
            eprintln!("skipping: the OpenSSH agent pipe did not list keys");
            return;
        };
        if !keys.iter().any(|(algorithm, _)| algorithm == "ssh-rsa") {
            eprintln!("skipping: the agent holds no RSA key");
            return;
        }
    }
    let (port, seen) = serve_once(|algorithm| algorithm.clone().is_rsa()).await;
    let outcome = connect_and_authenticate(&config(port), trust_all()).await;
    let seen = seen.lock().clone();
    eprintln!("verified: {seen:?}");
    // Every key the agent offered and signed for is recorded, the refused
    // ones too. No RSA among them is an agent with no RSA key, on any
    // platform: the check above only runs on Windows.
    let Some((algorithm, _)) = seen
        .iter()
        .rev()
        .find(|(algorithm, _)| algorithm.starts_with("rsa-") || algorithm == "ssh-rsa")
    else {
        eprintln!("skipping: the agent offered no RSA key");
        return;
    };
    outcome.expect("an RSA key from the agent signs in");
    assert!(
        algorithm == "rsa-sha2-256" || algorithm == "rsa-sha2-512",
        "signed with {algorithm}, which current servers refuse"
    );
}
