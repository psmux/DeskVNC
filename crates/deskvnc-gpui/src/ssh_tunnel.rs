use std::{sync::Arc, time::Duration};

use remote_core::{
    options::Connector,
    transport::{ConnectFuture, TransportError},
    BoxedStream, ConnectOptions, ProtocolKind, StreamConnector,
};
use ssh_transport::{SshAuth, SshConfig, SshTunnel};
use vnc_store::{StoredCredentials, TunnelAuth, TunnelSettings};

pub fn config(
    settings: TunnelSettings,
    options: &ConnectOptions,
    stored: &mut StoredCredentials,
) -> anyhow::Result<SshConfig> {
    let host = settings.host.trim();
    let host = if host.is_empty() { &options.host } else { host };
    let user = settings.user.trim();
    let user = if user.is_empty() {
        std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .ok()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("Enter the SSH gateway username"))?
    } else {
        user.to_owned()
    };
    anyhow::ensure!(settings.port != 0, "Enter a valid SSH gateway port");
    let mut config = SshConfig::new(host, user);
    config.port = settings.port;
    config.auth = match settings.auth {
        TunnelAuth::Stored => stored
            .ssh_passphrase
            .take()
            .map_or(SshAuth::Agent, SshAuth::Password),
        TunnelAuth::KeyFile => {
            let path = settings
                .key_path
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("Choose an SSH private key file"))?;
            SshAuth::KeyFile {
                path: path.into(),
                passphrase: stored.ssh_passphrase.take(),
            }
        }
        TunnelAuth::Agent => SshAuth::Agent,
    };
    Ok(config)
}

pub fn apply(options: &mut ConnectOptions, tunnel: SshTunnel) {
    options.connector = Some(Connector(Arc::new(Carrier(tunnel))));
    if options.kind() == ProtocolKind::Vnc {
        options.vnc_mut().allow_insecure = true;
    }
}

struct Carrier(SshTunnel);

impl StreamConnector for Carrier {
    fn connect(&self, host: &str, port: u16, timeout: Duration) -> ConnectFuture<'_> {
        let host = host.to_owned();
        Box::pin(async move {
            match tokio::time::timeout(timeout, self.0.open_stream(&host, port)).await {
                Err(_) | Ok(Err(ssh_transport::Error::Timeout)) => Err(TransportError::Timeout),
                Ok(Err(error)) => Err(TransportError::Io(std::io::Error::other(error.to_string()))),
                Ok(Ok(stream)) => Ok(Box::pin(stream) as BoxedStream),
            }
        })
    }

    fn describe(&self) -> String {
        self.0.endpoint()
    }
}
