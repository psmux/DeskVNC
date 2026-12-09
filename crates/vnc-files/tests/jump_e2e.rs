//! End to end: an SFTP sidecar to a machine only an SSH gateway can reach,
//! its SSH connection carried inside a `direct-tcpip` channel the gateway
//! opened (issue #135). Needs two real SSH servers, so it is ignored by
//! default; run it with
//!
//! ```text
//! DVNC_E2E_GATEWAY_PORT=2201 DVNC_E2E_TARGET_PORT=2202 DVNC_E2E_USER=$USER \
//! DVNC_E2E_KEY=/path/to/id_ed25519 cargo test -p vnc-files --test jump_e2e -- --ignored
//! ```
//!
//! Both servers listen on 127.0.0.1. The target's address is resolved by the
//! gateway, exactly as a LAN address behind a NAT gateway would be.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use vnc_files::{
    FileTransferConfig, HostKeyDecision, HostKeyVerifier, SftpSession, SshAuth, SshConfig,
    SshTunnel,
};

/// Trusts every key and records where each was asked for, so the test can
/// check the far machine is decided under its own address and port.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<(String, u16)>>>);

impl HostKeyVerifier for Recorder {
    fn verify(&self, host: &str, port: u16, _: &str, _: &str) -> HostKeyDecision {
        self.0.lock().unwrap().push((host.to_string(), port));
        HostKeyDecision::Trusted
    }
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn ssh(port: u16) -> SshConfig {
    let mut cfg = SshConfig::new("127.0.0.1", env("DVNC_E2E_USER"));
    cfg.port = port;
    cfg.auth = SshAuth::KeyFile {
        path: PathBuf::from(env("DVNC_E2E_KEY")),
        passphrase: None,
    };
    cfg
}

#[tokio::test]
#[ignore = "needs two SSH servers, see the module comment"]
async fn sftp_runs_through_the_tunnel_gateway() {
    let gateway_port: u16 = env("DVNC_E2E_GATEWAY_PORT").parse().unwrap();
    let target_port: u16 = env("DVNC_E2E_TARGET_PORT").parse().unwrap();
    let seen = Recorder::default();

    let tunnel = SshTunnel::connect(ssh(gateway_port), seen.clone())
        .await
        .expect("the gateway signs in");
    let stream = tunnel
        .open_stream("127.0.0.1", target_port)
        .await
        .expect("the gateway reaches the target");
    let cfg = FileTransferConfig {
        ssh: ssh(target_port),
        default_remote_dir: None,
        conflict: Default::default(),
    };
    let sftp = SftpSession::connect_over(cfg, seen.clone(), Box::new(stream))
        .await
        .expect("sftp over the gateway");

    let home = sftp.home_dir().await.expect("home");
    let listed = sftp.list_dir(&home).await.expect("listing");
    println!("home {home}: {} entries", listed.len());
    assert_eq!(sftp.port(), target_port);

    let asked = seen.0.lock().unwrap().clone();
    assert_eq!(
        asked,
        vec![
            ("127.0.0.1".to_string(), gateway_port),
            ("127.0.0.1".to_string(), target_port)
        ],
        "each machine's key is decided under its own port"
    );
    sftp.close().await.unwrap();
    tunnel.close().await;
}
