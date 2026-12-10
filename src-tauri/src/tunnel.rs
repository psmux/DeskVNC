//! SSH tunnelling for the RFB stream: the shell half.
//!
//! A host profile's `ssh_tunnel` column holds the JSON blob
//! [`SshTunnelSettings`]. When it is present and enabled, `connect_session`
//! calls [`establish`] before spawning the session; the returned connector is
//! injected into `vnc_core::ConnectOptions`, and every connection attempt,
//! including the supervisor's automatic reconnects, then runs over a
//! `direct-tcpip` channel instead of a local TCP socket (see
//! `ssh_transport::tunnel`).
//!
//! SECURITY INVARIANTS (same as the SFTP sidecar, `commands/files.rs`):
//! - The webview only ever picks an auth *kind*; passwords/passphrases are
//!   loaded from the keychain here in Rust and never cross back into JS.
//! - Host keys are trust-on-first-use against the same pin store the Files
//!   panel uses. An unknown key becomes a prompt outcome; a *changed* key is
//!   a hard stop with no "continue anyway".

use std::sync::Arc;

use ssh_transport::{Error as SshError, SshConfig, SshTunnel};
use tauri::{AppHandle, Manager};
use vnc_transport::{BoxedStream, ConnectFuture, StreamConnector, TransportError};

use crate::commands::files::{build_auth, local_username, AuthKind, FilesState};

/// The `hosts.ssh_tunnel` JSON blob (camelCase, written by the host editor).
///
/// Unknown fields are ignored so a blob written by a newer build still parses;
/// a blob that fails to parse fails the connect instead of silently skipping
/// the tunnel, connecting in the clear when the user asked for a tunnel is
/// exactly the failure mode this feature exists to prevent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshTunnelSettings {
    #[serde(default)]
    pub enabled: bool,
    /// SSH gateway host. Empty means "the profile's VNC address", the common
    /// case where VNC and SSH live on the same machine.
    #[serde(default)]
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    /// Remote user. Empty means "same as the local user".
    #[serde(default)]
    pub user: String,
    #[serde(default = "default_auth")]
    pub auth: AuthKind,
    /// Private key path for `key-file` auth.
    #[serde(default)]
    pub key_path: Option<String>,
    /// The Files panel's own SSH login for this host (issue #135), kept as
    /// raw JSON and read by [`SshTunnelSettings::files_login`]. Raw so that a
    /// value this build does not understand there can never fail the
    /// tunnel's own parse, which would stop the desktop from connecting.
    #[serde(default)]
    pub files: Option<serde_json::Value>,
}

/// How a VNC or RDP host's Files panel signs in over SSH (issue #135): the
/// `files` object inside the `ssh_tunnel` blob. It lives there because the
/// tunnel blob is already this host's "how to reach it over SSH" record, and
/// a build that predates it ignores the key.
///
/// None of it is secret. The user name and the password (or key passphrase)
/// are in the credential store under the host's id, as `sftpUser` and
/// `sftpPassword`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesLogin {
    /// The SSH port on the host. `None` keeps the port the Files panel has
    /// always used: the tunnel's when the tunnel's server is this machine,
    /// otherwise 22.
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub auth: FilesAuth,
    /// The private key file for `key-file`.
    #[serde(default)]
    pub key_path: Option<String>,
    /// A saved credential to sign in with instead of the host's own login.
    #[serde(default)]
    pub credential_id: Option<String>,
}

/// How [`FilesLogin`] signs in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilesAuth {
    #[default]
    Password,
    KeyFile,
    Agent,
}

/// Where the Files panel of a VNC or RDP host lands, and how it gets there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesRoute {
    /// The machine the SFTP login is for: the host's own address.
    pub address: String,
    /// Its SSH port.
    pub port: u16,
    /// The tunnel to go through, when the host's tunnel is on and its SSH
    /// server is another machine (a gateway in front of a LAN, issue #135).
    /// `None` dials the host directly.
    pub via: Option<SshTunnelSettings>,
    /// The Files login saved for the host, when one is.
    pub login: Option<FilesLogin>,
}

/// The Files route for a host at `address` with these tunnel settings.
///
/// The port mirrors what the session window has always asked for
/// (`sideChannelLogin` in `ui/src/lib/types.ts`): the saved Files port, else
/// the tunnel's port when the tunnel's server is this same machine, else 22.
/// The two must agree, because `files_connect` uses a host's saved login only
/// when the port it was asked to dial is this one.
pub fn files_route(address: &str, tunnel: Option<&SshTunnelSettings>) -> FilesRoute {
    let login = tunnel.and_then(SshTunnelSettings::files_login);
    let same_machine = tunnel.is_some_and(|t| {
        t.host.trim().is_empty()
            || crate::commands::session::same_address(&t.gateway_host(address), address)
    });
    let port = login
        .as_ref()
        .and_then(|l| l.port)
        .or_else(|| tunnel.filter(|_| same_machine).map(|t| t.port))
        .unwrap_or(vnc_files::DEFAULT_SSH_PORT);
    let via = tunnel.filter(|t| t.enabled && !same_machine).cloned();
    FilesRoute {
        address: address.to_string(),
        port,
        via,
        login,
    }
}

fn default_ssh_port() -> u16 {
    vnc_files::DEFAULT_SSH_PORT
}

fn default_auth() -> AuthKind {
    AuthKind::Stored
}

impl SshTunnelSettings {
    /// Parse the stored blob. `None` when the column is empty/null-ish.
    pub fn parse(raw: &str) -> Result<Option<Self>, String> {
        let raw = raw.trim();
        if raw.is_empty() || raw == "null" {
            return Ok(None);
        }
        serde_json::from_str(raw)
            .map(Some)
            .map_err(|e| format!("the ssh tunnel settings could not be read: {e}"))
    }

    /// The machine the tunnel dials: its own host, or the VNC address when
    /// none is set. A password manager item is checked against this too, so
    /// it must be the very address [`establish`] dials.
    pub fn gateway_host(&self, vnc_address: &str) -> String {
        if self.host.trim().is_empty() {
            vnc_address.to_string()
        } else {
            self.host.trim().to_string()
        }
    }

    /// The Files login saved in this blob, or `None` when there is none or
    /// it does not parse (then the panel behaves as it did before #135).
    pub fn files_login(&self) -> Option<FilesLogin> {
        let raw = self.files.as_ref().filter(|v| v.is_object())?;
        match serde_json::from_value(raw.clone()) {
            Ok(login) => Some(login),
            Err(e) => {
                tracing::warn!("the saved file transfer login could not be read: {e}");
                None
            }
        }
    }
}

/// What [`establish`] produced.
pub enum TunnelOutcome {
    /// Tunnel up; inject this into `ConnectOptions::connector`.
    Ready(vnc_core::Connector),
    /// First contact with the gateway's host key: the UI must prompt, then
    /// call `connect_session` again with `acceptSshHostKey`.
    HostKeyPrompt {
        host: String,
        port: u16,
        key_type: String,
        fingerprint: String,
    },
    /// The pinned gateway key changed. HARD STOP.
    HostKeyChanged {
        host: String,
        port: u16,
        expected: String,
        actual: String,
    },
}

/// Dial the SSH gateway for a tunnelled profile and wrap it as a connector.
///
/// `accept_host_key` mirrors `files_connect`: when it equals the fingerprint
/// of a first-contact prompt the key is pinned (persistently) and the dial is
/// retried exactly once.
pub async fn establish(
    app: &AppHandle,
    settings: &SshTunnelSettings,
    vnc_address: &str,
    profile_id: Option<&str>,
    accept_host_key: Option<&str>,
) -> Result<TunnelOutcome, String> {
    Ok(
        match dial_gateway(app, settings, vnc_address, profile_id, accept_host_key).await? {
            GatewayOutcome::Ready(tunnel) => {
                TunnelOutcome::Ready(vnc_core::Connector(Arc::new(TunnelConnector { tunnel })))
            }
            GatewayOutcome::HostKeyPrompt {
                host,
                port,
                key_type,
                fingerprint,
            } => TunnelOutcome::HostKeyPrompt {
                host,
                port,
                key_type,
                fingerprint,
            },
            GatewayOutcome::HostKeyChanged {
                host,
                port,
                expected,
                actual,
            } => TunnelOutcome::HostKeyChanged {
                host,
                port,
                expected,
                actual,
            },
        },
    )
}

/// What [`dial_gateway`] produced: the live SSH connection to the gateway, or
/// the same host key outcomes as [`TunnelOutcome`].
pub enum GatewayOutcome {
    Ready(Arc<SshTunnel>),
    HostKeyPrompt {
        host: String,
        port: u16,
        key_type: String,
        fingerprint: String,
    },
    HostKeyChanged {
        host: String,
        port: u16,
        expected: String,
        actual: String,
    },
}

/// Dial and sign in to a tunnel's SSH server, with the tunnel's own login.
/// Shared by the desktop session ([`establish`]) and the Files panel, which
/// reaches a host behind the same gateway through it (issue #135).
pub async fn dial_gateway(
    app: &AppHandle,
    settings: &SshTunnelSettings,
    vnc_address: &str,
    profile_id: Option<&str>,
    accept_host_key: Option<&str>,
) -> Result<GatewayOutcome, String> {
    let auth = build_auth(app, settings.auth, settings.key_path.as_deref(), profile_id).await?;
    let username = if settings.user.trim().is_empty() {
        local_username()?
    } else {
        settings.user.clone()
    };
    let gateway = settings.gateway_host(vnc_address);

    // The tunnel rides the bare carrier: it wants somewhere to dial and an
    // identity, and none of the file-panel settings mean anything to it.
    let mut cfg = SshConfig::new(gateway, username);
    cfg.port = settings.port;
    cfg.auth = auth;

    let files = app.state::<FilesState>();
    let pins = files.host_key_verifier();

    let tunnel = match SshTunnel::connect(cfg.clone(), pins.clone()).await {
        Ok(tunnel) => tunnel,
        Err(SshError::HostKeyUnknown {
            host,
            port,
            key_type,
            fingerprint,
        }) => {
            // The user already saw this fingerprint and accepted it: pin and
            // retry exactly once, the same dance as `files_connect`.
            if accept_host_key == Some(fingerprint.as_str()) {
                files.trust_host_key(&host, port, &key_type, &fingerprint);
                SshTunnel::connect(cfg.clone(), pins)
                    .await
                    .map_err(|e| e.to_string())?
            } else {
                return Ok(GatewayOutcome::HostKeyPrompt {
                    host,
                    port,
                    key_type,
                    fingerprint,
                });
            }
        }
        // HARD STOP. Never promptable, never retried (PRD/08 §4, PRD/10 §4.3).
        Err(SshError::HostKeyChanged {
            host,
            port,
            expected,
            actual,
        }) => {
            tracing::error!(%host, port, "ssh host key CHANGED, refusing to tunnel");
            return Ok(GatewayOutcome::HostKeyChanged {
                host,
                port,
                expected,
                actual,
            });
        }
        Err(e) => return Err(e.to_string()),
    };

    // A successful connect means the pin verified; refresh last-seen.
    files.touch_host_key(&cfg.host, cfg.port);

    Ok(GatewayOutcome::Ready(Arc::new(tunnel)))
}

/// Adapter: a [`SshTunnel`] as the session core's [`StreamConnector`].
///
/// Lives here rather than in `vnc-files` so that crate stays free of a
/// `vnc-transport` dependency; the shell is the one place that knows both.
struct TunnelConnector {
    tunnel: Arc<SshTunnel>,
}

impl StreamConnector for TunnelConnector {
    fn connect(&self, host: &str, port: u16, timeout: std::time::Duration) -> ConnectFuture<'_> {
        let host = host.to_string();
        Box::pin(async move {
            let opening = self.tunnel.open_stream(&host, port);
            let stream = match tokio::time::timeout(timeout, opening).await {
                Err(_) => return Err(TransportError::Timeout),
                Ok(Ok(stream)) => stream,
                Ok(Err(SshError::Timeout)) => return Err(TransportError::Timeout),
                Ok(Err(e)) => return Err(TransportError::Io(std::io::Error::other(e.to_string()))),
            };
            Ok(Box::pin(stream) as BoxedStream)
        })
    }

    fn describe(&self) -> String {
        format!("ssh tunnel via {}", self.tunnel.endpoint())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_null_blob_means_no_tunnel() {
        assert!(SshTunnelSettings::parse("").unwrap().is_none());
        assert!(SshTunnelSettings::parse("  ").unwrap().is_none());
        assert!(SshTunnelSettings::parse("null").unwrap().is_none());
    }

    #[test]
    fn a_full_blob_parses_with_camel_case_keys() {
        let settings = SshTunnelSettings::parse(
            r#"{ "enabled": true, "host": "gate.example.com", "port": 2222,
                 "user": "pi", "auth": "key-file", "keyPath": "/home/pi/.ssh/id_ed25519" }"#,
        )
        .unwrap()
        .unwrap();
        assert!(settings.enabled);
        assert_eq!(settings.host, "gate.example.com");
        assert_eq!(settings.port, 2222);
        assert_eq!(settings.user, "pi");
        assert_eq!(settings.auth, AuthKind::KeyFile);
        assert_eq!(
            settings.key_path.as_deref(),
            Some("/home/pi/.ssh/id_ed25519")
        );
    }

    #[test]
    fn defaults_cover_everything_but_enabled() {
        let settings = SshTunnelSettings::parse(r#"{ "enabled": true }"#)
            .unwrap()
            .unwrap();
        assert!(settings.enabled);
        assert_eq!(settings.host, "");
        assert_eq!(settings.port, 22);
        assert_eq!(settings.user, "");
        assert_eq!(settings.auth, AuthKind::Stored);
        assert!(settings.key_path.is_none());

        let disabled = SshTunnelSettings::parse(r#"{}"#).unwrap().unwrap();
        assert!(!disabled.enabled);
    }

    /// A malformed blob must fail the connect, not silently skip the tunnel:
    /// connecting in the clear when a tunnel was asked for is the one failure
    /// mode this feature exists to prevent.
    #[test]
    fn a_malformed_blob_is_an_error_not_a_silent_skip() {
        assert!(SshTunnelSettings::parse("{not json").is_err());
        assert!(SshTunnelSettings::parse(r#"{"enabled": "maybe"}"#).is_err());
    }

    fn parsed(json: &str) -> SshTunnelSettings {
        SshTunnelSettings::parse(json).unwrap().unwrap()
    }

    /// Issue #135. With no tunnel and no Files login the panel dials port 22
    /// on the host itself, as it always has.
    #[test]
    fn a_host_with_nothing_saved_gets_files_on_port_22_directly() {
        let route = files_route("192.0.2.10", None);
        assert_eq!(route.address, "192.0.2.10");
        assert_eq!(route.port, 22);
        assert!(route.via.is_none());
        assert!(route.login.is_none());
    }

    /// A tunnel whose SSH server is the host itself lends its port, the same
    /// as `sideChannelLogin` in the webview, and is not a jump.
    #[test]
    fn a_tunnel_to_the_host_itself_lends_its_port_and_is_no_jump() {
        let tunnel = parsed(r#"{ "enabled": true, "port": 2222 }"#);
        let route = files_route("box.example.com", Some(&tunnel));
        assert_eq!(route.port, 2222);
        assert!(route.via.is_none());

        let spelled = parsed(r#"{ "enabled": true, "host": "BOX.example.com.", "port": 2200 }"#);
        let route = files_route("box.example.com", Some(&spelled));
        assert_eq!(route.port, 2200);
        assert!(route.via.is_none());
    }

    /// A host behind NAT: the tunnel's server is a gateway, so the Files
    /// panel goes through it to the host's own SSH port.
    #[test]
    fn a_tunnel_through_a_gateway_carries_the_file_transfer() {
        let tunnel = parsed(
            r#"{ "enabled": true, "host": "gate.example.com", "port": 2222, "user": "jump",
                 "files": { "port": 22, "auth": "password" } }"#,
        );
        let route = files_route("192.0.2.20", Some(&tunnel));
        assert_eq!(route.address, "192.0.2.20");
        assert_eq!(route.port, 22);
        assert_eq!(route.via.as_ref().map(|v| v.port), Some(2222));
        assert_eq!(
            route.login.as_ref().map(|l| l.auth),
            Some(FilesAuth::Password)
        );

        // Switched off, the tunnel carries nothing, and its port is the
        // gateway's, not the host's.
        let off = parsed(r#"{ "enabled": false, "host": "gate.example.com", "port": 2222 }"#);
        let route = files_route("192.0.2.20", Some(&off));
        assert!(route.via.is_none());
        assert_eq!(route.port, 22);
    }

    #[test]
    fn a_saved_files_login_names_its_port_and_sign_in() {
        let tunnel = parsed(
            r#"{ "files": { "port": 2022, "auth": "key-file", "keyPath": "/k/id", "credentialId": "c1" } }"#,
        );
        let route = files_route("192.0.2.30", Some(&tunnel));
        assert_eq!(route.port, 2022);
        assert_eq!(
            route.login,
            Some(FilesLogin {
                port: Some(2022),
                auth: FilesAuth::KeyFile,
                key_path: Some("/k/id".into()),
                credential_id: Some("c1".into()),
            })
        );
    }

    /// A Files login this build cannot read must not stop the desktop from
    /// connecting through its tunnel: it is dropped, and the panel behaves as
    /// it did before there was one.
    #[test]
    fn an_unreadable_files_login_never_breaks_the_tunnel() {
        let tunnel = parsed(r#"{ "enabled": true, "files": { "auth": "smartcard" } }"#);
        assert!(tunnel.enabled);
        assert!(tunnel.files_login().is_none());
        let tunnel = parsed(r#"{ "enabled": true, "files": "nonsense" }"#);
        assert!(tunnel.files_login().is_none());
        assert_eq!(files_route("h", Some(&tunnel)).port, 22);
    }

    /// A blob written by a newer build with extra fields must still parse.
    #[test]
    fn unknown_fields_are_tolerated() {
        let settings =
            SshTunnelSettings::parse(r#"{ "enabled": true, "hopCount": 3, "host": "h" }"#)
                .unwrap()
                .unwrap();
        assert!(settings.enabled);
        assert_eq!(settings.host, "h");
    }
}
