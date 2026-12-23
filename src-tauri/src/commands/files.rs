//! File-transfer commands: the SFTP sidecar (PRD/08).
//!
//! Shape mirrors `commands/session.rs`:
//! - one entry per session id in shared state,
//! - every command returns `Result<_, String>`,
//! - progress goes to the *session's own window* as JSON on `files://event`,
//!   flat, with `sessionId` alongside a kebab-case `type` tag, exactly like
//!   `session://event` (see `src-tauri/IPC_CONTRACT.md`).
//!
//! SECURITY INVARIANTS
//! 1. Credentials travel JS → Rust only. `files_connect` takes an auth *kind*
//!    plus, for a saved host, nothing at all, the password/passphrase is
//!    loaded from the keychain on a blocking thread inside this module and
//!    never crosses back into the webview (`SshAuth` does not implement
//!    `Serialize`).
//! 2. Every server-supplied path goes through `vnc_files::path` before it is
//!    used. A malicious directory listing cannot write outside the folder the
//!    user picked in the native dialog.
//! 3. Host keys are trust-on-first-use. An unknown key returns a prompt
//!    payload; a *changed* key is a hard stop with no "continue anyway".

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::mpsc;
use vnc_files::{
    Error as FilesError, FileTransferConfig, HostKeyStore, RemoteEntry, SftpSession, SshAuth,
    SshConfig, SshTunnel, TransferEvent, TransferQueue, MAX_CONCURRENT_TRANSFERS,
};
use zeroize::Zeroize;

use crate::tunnel::{FilesAuth, FilesRoute};

use crate::agent::server::{FileAnswer, FileAsk, FileRefusal};

/// Filename of the SSH host-key pin store inside the app data directory.
/// Pins are not secrets (they are public-key fingerprints), so plain JSON next
/// to the rest of the app data is the right place, same reasoning as the
/// SQLite `cert_pins` table for TLS.
const PIN_FILE: &str = "ssh_host_keys.json";

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// A live SFTP sidecar bound to a VNC session.
pub struct FilesEntry {
    sftp: Arc<SftpSession>,
    queue: Arc<TransferQueue>,
    /// Window that receives this session's `files://event` traffic.
    window_label: String,
    home: String,
    /// The SSH tunnel's gateway this sidecar's own SSH connection runs
    /// through, for a host only the gateway can reach (issue #135). Held so
    /// the channel under the sidecar lives as long as the sidecar does.
    via: Option<Arc<SshTunnel>>,
}

/// File-transfer state, `app.manage`d alongside `AppState`.
pub struct FilesState {
    sessions: Mutex<HashMap<String, Arc<FilesEntry>>>,
    host_keys: Arc<Mutex<HostKeyStore>>,
    pin_path: PathBuf,
}

impl FilesState {
    /// `data_dir` is the same per-user app data directory the store and
    /// credential vault use.
    pub fn new(data_dir: PathBuf) -> Self {
        let pin_path = data_dir.join(PIN_FILE);
        let mut host_keys = std::fs::read_to_string(&pin_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<HostKeyStore>(&raw).ok())
            .unwrap_or_default();
        // A file written before host keys were pinned on the canonical host
        // can hold one machine twice, e.g. `studio.local` and `studio.local.`.
        // Merging them here keeps one entry per machine, so removing a pin
        // cannot leave a shadow copy behind to hard-stop the next connect.
        // The merged store is written back by the next `persist_pins`, so
        // startup stays read-only.
        let merged = host_keys.collapse_duplicates();
        if merged > 0 {
            tracing::info!("merged {merged} duplicate ssh host-key pin(s)");
        }
        Self {
            sessions: Mutex::new(HashMap::new()),
            host_keys: Arc::new(Mutex::new(host_keys)),
            pin_path,
        }
    }

    fn entry(&self, session_id: &str) -> Result<Arc<FilesEntry>, String> {
        self.sessions
            .lock()
            .get(session_id)
            .cloned()
            .ok_or_else(|| format!("no file-transfer session for {session_id}"))
    }

    fn persist_pins(&self) {
        let snapshot = self.host_keys.lock().clone();
        let path = self.pin_path.clone();
        match serde_json::to_string_pretty(&snapshot) {
            Ok(json) => {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Err(e) = std::fs::write(&path, json) {
                    tracing::warn!("could not persist ssh host-key pins: {e}");
                }
            }
            Err(e) => tracing::warn!("could not serialize ssh host-key pins: {e}"),
        }
    }

    /// The shared SSH host-key pin store, in the shape [`SshTunnel`] and
    /// [`SftpSession`] verify against. One store for both features: trusting
    /// a machine once covers its tunnel and its Files panel alike.
    pub fn host_key_verifier(&self) -> Arc<Mutex<HostKeyStore>> {
        self.host_keys.clone()
    }

    /// Pin a host key the user has explicitly accepted, and persist.
    pub fn trust_host_key(&self, host: &str, port: u16, key_type: &str, fingerprint: &str) {
        self.host_keys
            .lock()
            .trust(host, port, key_type, fingerprint, now_secs());
        self.persist_pins();
    }

    /// Refresh a pin's last-seen stamp after a verified connect, and persist.
    pub fn touch_host_key(&self, host: &str, port: u16) {
        self.host_keys.lock().touch(host, port, now_secs());
        self.persist_pins();
    }

    /// Cancel and forget every sidecar bound to a window (window closing).
    pub fn shutdown_for_window(&self, window_label: &str) {
        let doomed: Vec<String> = self
            .sessions
            .lock()
            .iter()
            .filter(|(_, e)| e.window_label == window_label)
            .map(|(id, _)| id.clone())
            .collect();
        for id in doomed {
            if let Some(entry) = self.sessions.lock().remove(&id) {
                entry.queue.cancel_all();
            }
        }
    }

    /// Cancel every sidecar (app exit).
    pub fn shutdown_all(&self) {
        for (_, entry) in self.sessions.lock().drain() {
            entry.queue.cancel_all();
        }
    }
}

// ---------------------------------------------------------------------------
// Wire types
// ---------------------------------------------------------------------------

/// One local directory entry (left-hand pane). The Tauri fs plugin is
/// deliberately not enabled (PRD/08 §4), so local browsing goes through this
/// narrow command instead of a broad filesystem capability.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<i64>,
    pub is_symlink: bool,
}

/// Result of `files_connect`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum ConnectOutcome {
    /// Connected; the panel can open at `home`.
    #[serde(rename_all = "camelCase")]
    Connected {
        host: String,
        port: u16,
        username: String,
        home: String,
    },
    /// First contact. Show the fingerprint, and if the user accepts call
    /// `files_connect` again with `acceptHostKey` set to this fingerprint.
    #[serde(rename_all = "camelCase")]
    HostKeyPrompt {
        host: String,
        port: u16,
        key_type: String,
        fingerprint: String,
    },
    /// The pinned key changed. **Hard stop**, there is deliberately no way to
    /// accept this from the UI (PRD/08 §4).
    #[serde(rename_all = "camelCase")]
    HostKeyChanged {
        host: String,
        port: u16,
        expected: String,
        actual: String,
    },
    /// No SSH login is saved for this machine, or the saved one was refused
    /// (issue #135). The panel asks for a user name and password and calls
    /// `files_connect` again with `password` set. Only ever returned to a
    /// person: an agent's sidecar is refused instead, and never prompts.
    #[serde(rename_all = "camelCase")]
    LoginNeeded {
        host: String,
        port: u16,
        /// The user name to offer; empty means "the same user as here".
        username: String,
        reason: LoginReason,
        /// What the server or the agent said, for the line under the form.
        detail: String,
        /// The connect names a saved host at its own address, so a typed
        /// login can be saved for it. False when the host's Files login is
        /// a saved credential kept in a password manager, which a typed
        /// password must not replace.
        can_remember: bool,
    },
}

/// Why [`ConnectOutcome::LoginNeeded`] asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LoginReason {
    /// Nothing was saved and no SSH agent could sign in.
    NoneSaved,
    /// A login was tried and the server said no.
    Refused,
}

/// A password typed into the Files panel's login form. JS to Rust only: not
/// `Serialize`, redacted in `Debug`, wiped when dropped.
#[derive(Clone, Default, serde::Deserialize)]
#[serde(transparent)]
pub struct TypedSecret(String);

impl TypedSecret {
    fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for TypedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TypedSecret(***)")
    }
}

impl Drop for TypedSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Result of `files_status`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesStatus {
    pub connected: bool,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub home: Option<String>,
    pub active_transfers: usize,
    pub queue_limit: usize,
}

/// The auth choice the webview is allowed to make. The secret itself is never
/// part of this, see the module-level security invariants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthKind {
    /// Use the stored SSH passphrase / password for this host profile.
    Stored,
    /// Use the given private key file with the stored passphrase.
    KeyFile,
    /// ssh-agent / Pageant / Windows OpenSSH pipe.
    Agent,
}

/// Connection request from the webview. Deliberately *not* `FileTransferConfig`
///, that type carries secrets, and nothing carrying a secret is accepted from
/// JS here.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesConnectRequest {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub username: String,
    #[serde(default = "default_auth")]
    pub auth: AuthKind,
    /// Private key path for `key-file` auth (chosen through the native dialog).
    #[serde(default)]
    pub key_path: Option<String>,
    /// Host profile whose keychain entry holds the password/passphrase.
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub default_remote_dir: Option<String>,
    #[serde(default)]
    pub conflict: vnc_files::ConflictPolicy,
    /// A password the person typed into the panel's login form, after a
    /// `login-needed` outcome. Signs in as `username` with it, whatever
    /// `auth` says. Never sent back.
    #[serde(default)]
    pub password: Option<TypedSecret>,
    /// Save that typed login for the host once it has worked. Only honoured
    /// for a saved VNC or RDP host dialled at its own address and SSH port.
    #[serde(default)]
    pub remember: bool,
    /// With `remember`: save the login as a saved credential of this name
    /// (issue #135) and point the host's Files login at it. Blank or absent
    /// keeps it on the host alone, which is what an older webview asks for.
    #[serde(default)]
    pub remember_name: Option<String>,
}

fn default_port() -> u16 {
    vnc_files::DEFAULT_SSH_PORT
}

fn default_auth() -> AuthKind {
    AuthKind::Stored
}

// ---------------------------------------------------------------------------
// Commands, connection lifecycle
// ---------------------------------------------------------------------------

/// Is SSH reachable? Drives the enabled/disabled state of the toolbar Files
/// button (PRD/08 §2.1). Never errors: "no" is an answer.
#[tauri::command]
pub async fn files_probe(host: String, port: Option<u16>) -> Result<bool, String> {
    let port = port.unwrap_or(vnc_files::DEFAULT_SSH_PORT);
    Ok(vnc_files::probe_ssh(&host, port, Duration::from_millis(1500)).await)
}

/// Open the SFTP sidecar for a session.
///
/// Call again with `acceptHostKey` set to the fingerprint from a
/// `host-key-prompt` outcome to pin the key and connect.
#[tauri::command]
pub async fn files_connect(
    window: tauri::WebviewWindow,
    app: AppHandle,
    state: State<'_, FilesState>,
    session_id: String,
    config: FilesConnectRequest,
    accept_host_key: Option<String>,
) -> Result<ConnectOutcome, String> {
    crate::windows::validate_session_id(&session_id)?;

    // Already connected to the same endpoint: reuse it, don't stack sidecars.
    if let Ok(existing) = state.entry(&session_id) {
        if existing.sftp.host() == config.host && existing.sftp.port() == config.port {
            return Ok(ConnectOutcome::Connected {
                host: existing.sftp.host().to_string(),
                port: existing.sftp.port(),
                username: existing.sftp.username().to_string(),
                home: existing.home.clone(),
            });
        }
        disconnect_entry(&state, &session_id).await;
    }

    let asker = super::providers::Asker::Person {
        window_label: window.label().to_string(),
    };
    // The saved host is only used at its own address (see `saved_host_for_address`),
    // for its vault item and for the secret DeskVNC keeps alike. A VNC or RDP
    // host is also checked on the SSH port: its Files login and its tunnel are
    // for its own SSH port, which Rust works out from the host (`files_route`)
    // rather than taking the webview's word for it.
    let saved = saved_host_for_address(&app, config.profile_id.as_deref(), &config.host).await;
    let (saved, route) = desktop_login_route(saved, config.port);
    let profile_id = saved.as_ref().map(|p| p.id.clone());
    // A typed login may be saved for the host, except over a saved
    // credential kept in a password manager: that link stays as it is.
    let can_remember = match route.as_ref() {
        Some(route) => !files_login_in_vault(&app, route).await,
        None => false,
    };

    let ask = LoginAsk {
        host: &config.host,
        port: config.port,
        username: &config.username,
        auth: config.auth,
        key_path: config.key_path.as_deref(),
        password: config.password.as_ref().map(TypedSecret::expose),
    };
    let plan = match plan_login(&app, &asker, &ask, saved.as_ref(), route.as_ref()).await? {
        Planned::Ready(plan) => plan,
        Planned::Ask { username } => {
            return Ok(ConnectOutcome::LoginNeeded {
                host: config.host.clone(),
                port: config.port,
                username,
                reason: LoginReason::NoneSaved,
                detail: String::new(),
                can_remember,
            })
        }
    };
    let username = match plan.user.clone() {
        Some(user) => user,
        None => local_username()?,
    };
    let cfg = FileTransferConfig {
        ssh: SshConfig {
            host: config.host.clone(),
            port: config.port,
            username: username.clone(),
            auth: plan.auth,
            connect_timeout_ms: 15_000,
        },
        default_remote_dir: config.default_remote_dir.clone(),
        conflict: config.conflict,
    };

    // A host behind its tunnel's gateway is reached through that gateway, on
    // an SSH connection of the Files panel's own (issue #135).
    let via = match route.as_ref().and_then(|r| r.via.as_ref()) {
        Some(tunnel) => {
            let address = saved
                .as_ref()
                .map(|p| p.address.as_str())
                .unwrap_or(&config.host);
            let gateway = tunnel.gateway_host(address);
            use crate::tunnel::GatewayOutcome;
            match crate::tunnel::dial_gateway(
                &app,
                tunnel,
                address,
                profile_id.as_deref(),
                accept_host_key.as_deref(),
            )
            .await
            .map_err(|e| {
                format!("Could not sign in to the SSH tunnel's server {gateway} to reach the files: {e}")
            })? {
                GatewayOutcome::Ready(tunnel) => Some((tunnel, gateway)),
                GatewayOutcome::HostKeyPrompt {
                    host,
                    port,
                    key_type,
                    fingerprint,
                } => {
                    return Ok(ConnectOutcome::HostKeyPrompt {
                        host,
                        port,
                        key_type,
                        fingerprint,
                    })
                }
                GatewayOutcome::HostKeyChanged {
                    host,
                    port,
                    expected,
                    actual,
                } => {
                    return Ok(ConnectOutcome::HostKeyChanged {
                        host,
                        port,
                        expected,
                        actual,
                    })
                }
            }
        }
        None => None,
    };
    let through = via.as_ref().map(|(tunnel, _)| tunnel);
    let gateway: Option<String> = via.as_ref().map(|(_, name)| name.clone());

    let pins = state.host_keys.clone();
    let attempt = match open_sftp(cfg.clone(), pins.clone(), through).await {
        Err(FilesError::HostKeyUnknown {
            host,
            port,
            key_type,
            fingerprint,
        }) => {
            // The user already saw this fingerprint and accepted it: pin and
            // retry exactly once.
            if accept_host_key.as_deref() == Some(fingerprint.as_str()) {
                pins.lock()
                    .trust(&host, port, &key_type, &fingerprint, now_secs());
                state.persist_pins();
                open_sftp(cfg, pins.clone(), through).await
            } else {
                return Ok(ConnectOutcome::HostKeyPrompt {
                    host,
                    port,
                    key_type,
                    fingerprint,
                });
            }
        }
        other => other,
    };
    let session = match attempt {
        Ok(session) => session,
        // HARD STOP. Never promptable, never retried, a changed host key
        // blocks file transfer just as it blocks tunnels (PRD/08 §4).
        Err(FilesError::HostKeyChanged {
            host,
            port,
            expected,
            actual,
        }) => {
            tracing::error!(%host, port, "ssh host key CHANGED, refusing file transfer");
            return Ok(ConnectOutcome::HostKeyChanged {
                host,
                port,
                expected,
                actual,
            });
        }
        // The login did not work: ask the person for one rather than leave
        // them with "no ssh agent is available" (issue #135).
        Err(e @ (FilesError::Auth { .. } | FilesError::Agent(_))) => {
            return Ok(ConnectOutcome::LoginNeeded {
                host: config.host.clone(),
                port: config.port,
                username: if plan.user.is_some() {
                    username
                } else {
                    String::new()
                },
                reason: plan.source.reason(),
                detail: e.to_string(),
                can_remember,
            })
        }
        Err(e) => {
            return Err(describe_connect_failure(
                &e,
                &config.host,
                config.port,
                gateway.as_deref(),
            ))
        }
    };

    // A successful connect means the pin verified; refresh last-seen.
    pins.lock().touch(&config.host, config.port, now_secs());
    state.persist_pins();

    // A typed login that worked, for a host that may keep it.
    if plan.source == LoginSource::Typed && config.remember && can_remember {
        if let (Some(profile), Some(password)) = (saved.as_ref(), config.password.as_ref()) {
            let name = non_blank(config.remember_name.clone());
            remember_files_login(
                &app,
                profile,
                config.username.trim(),
                password.expose(),
                name.as_deref(),
            )
            .await;
        }
    }

    let home = session.home_dir().await.unwrap_or_else(|_| ".".to_string());
    let entry = Arc::new(FilesEntry {
        sftp: Arc::new(session),
        queue: Arc::new(TransferQueue::new(MAX_CONCURRENT_TRANSFERS)),
        window_label: window.label().to_string(),
        home: home.clone(),
        via: via.map(|(tunnel, _)| tunnel),
    });
    state
        .sessions
        .lock()
        .insert(session_id.clone(), entry.clone());

    tracing::info!(session = %session_id, endpoint = %format!("{}:{}", config.host, config.port), through = gateway.as_deref().unwrap_or("direct"), "sftp sidecar ready");
    Ok(ConnectOutcome::Connected {
        host: entry.sftp.host().to_string(),
        port: entry.sftp.port(),
        username: entry.sftp.username().to_string(),
        home,
    })
}

/// Open the SFTP sidecar: directly, or over a channel `through` opens to the
/// same address and port from the tunnel gateway's side.
async fn open_sftp(
    cfg: FileTransferConfig,
    pins: Arc<Mutex<HostKeyStore>>,
    through: Option<&Arc<SshTunnel>>,
) -> Result<SftpSession, FilesError> {
    match through {
        None => SftpSession::connect(cfg, pins).await,
        Some(tunnel) => {
            let stream = tunnel
                .open_stream(&cfg.ssh.host, cfg.ssh.port)
                .await
                .map_err(|e| FilesError::Connect {
                    host: cfg.ssh.host.clone(),
                    port: cfg.ssh.port,
                    reason: match e {
                        ssh_transport::Error::Connect { reason, .. } => reason
                            .trim_start_matches(ssh_transport::UNREACHABLE_FROM_GATEWAY)
                            .to_string(),
                        other => other.to_string(),
                    },
                })?;
            SftpSession::connect_over(cfg, pins, Box::new(stream)).await
        }
    }
}

/// The sentence for a file transfer that could not reach SSH at all, in place
/// of a bare socket error. Anything else is the sidecar's own sentence.
fn describe_connect_failure(
    error: &FilesError,
    host: &str,
    port: u16,
    gateway: Option<&str>,
) -> String {
    let endpoint = vnc_files::host_port(host, port);
    let reason = match error {
        FilesError::Connect { reason, .. } => reason.clone(),
        FilesError::Timeout => "no answer".to_string(),
        FilesError::Io(e) => e.to_string(),
        other => return other.to_string(),
    };
    match gateway {
        Some(gateway) => format!(
            "The SSH tunnel's server {gateway} could not reach SSH on {endpoint} for file transfer ({reason}). The Files panel needs an SSH server on that computer, on the port set in the host's file transfer settings, and {gateway} has to allow forwarding to it."
        ),
        None => format!(
            "Could not reach SSH on {endpoint} for file transfer ({reason}). The Files panel needs an SSH server on that computer. Check the SSH port in the host's file transfer settings, or turn on the host's SSH tunnel if it can only be reached through another machine."
        ),
    }
}

/// The Files route of a saved VNC or RDP host, or `None` for any other kind
/// (an SSH host's terminal profile already says how to sign in to it, and
/// Boundary has no SSH side channel). A tunnel blob that does not parse reads
/// as no tunnel, which is what the webview makes of it too.
/// The saved host and its Files route, for an SSH sign in asked for on
/// `port`. A VNC or RDP host's Files login is for its own SSH port only, so
/// another port connects without anything saved for the host, the same for
/// the Files panel and the session terminal (issue #154).
fn desktop_login_route(
    saved: Option<vnc_store::HostProfile>,
    port: u16,
) -> (Option<vnc_store::HostProfile>, Option<FilesRoute>) {
    let route = saved.as_ref().and_then(desktop_files_route);
    match route {
        Some(route) if route.port != port => {
            tracing::warn!(
                asked = port,
                saved = route.port,
                "an SSH sign in asked for another port than the host's own; connecting without its saved login"
            );
            (None, None)
        }
        route => (saved, route),
    }
}

/// How the session terminal reaches a host and signs in to it.
pub(crate) struct TerminalSignIn {
    pub auth: SshAuth,
    pub username: String,
    /// The tunnel to go through, as [`FilesRoute::via`] says for the Files
    /// panel. Leaving it out dialled a host behind a gateway directly, which
    /// only ever timed out (issue #154).
    pub via: Option<TerminalGateway>,
}

/// A tunnel, and the saved host whose tunnel it is.
pub(crate) struct TerminalGateway {
    pub tunnel: crate::tunnel::SshTunnelSettings,
    pub address: String,
    pub profile_id: String,
}

/// How the session terminal of a saved host signs in (issue #154): exactly
/// as the Files panel does, through [`plan_login`], so a VNC or RDP host's
/// saved Files login (its user, password, key file, agent or saved
/// credential) opens the terminal too instead of falling back to the agent.
pub(crate) async fn terminal_sign_in(
    app: &AppHandle,
    window_label: &str,
    ask: &LoginAsk<'_>,
    profile_id: Option<&str>,
) -> Result<TerminalSignIn, String> {
    let asker = super::providers::Asker::Person {
        window_label: window_label.to_string(),
    };
    let saved = saved_host_for_address(app, profile_id, ask.host).await;
    let (saved, route) = desktop_login_route(saved, ask.port);
    match plan_login(app, &asker, ask, saved.as_ref(), route.as_ref()).await? {
        Planned::Ready(plan) => {
            let user = match plan.user {
                Some(user) => user,
                None => local_username()?,
            };
            let via = route
                .and_then(|r| r.via)
                .zip(saved)
                .map(|(tunnel, host)| TerminalGateway {
                    tunnel,
                    address: host.address,
                    profile_id: host.id,
                });
            Ok(TerminalSignIn {
                auth: plan.auth,
                username: user,
                via,
            })
        }
        Planned::Ask { .. } => Err(TERMINAL_NEEDS_PASSWORD.to_string()),
    }
}

/// What the terminal says when the host's saved SSH login has no password.
const TERMINAL_NEEDS_PASSWORD: &str = "the SSH login saved for this host has no password. Sign in once in the Files window and tick Remember, or add the password in the host's file transfer settings";

fn desktop_files_route(profile: &vnc_store::HostProfile) -> Option<FilesRoute> {
    match profile.protocol_kind() {
        Some(vnc_store::ProtocolKind::Vnc | vnc_store::ProtocolKind::Rdp) => {}
        _ => return None,
    }
    let tunnel = profile
        .ssh_tunnel
        .as_deref()
        .map(crate::tunnel::SshTunnelSettings::parse)
        .and_then(|parsed| match parsed {
            Ok(settings) => settings,
            Err(e) => {
                tracing::warn!(host = %profile.id, "{e}; the Files panel dials the host directly");
                None
            }
        });
    Some(crate::tunnel::files_route(
        &profile.address,
        tunnel.as_ref(),
    ))
}

/// Where a file transfer's login came from, which decides what a refusal
/// means to the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginSource {
    /// Typed into the panel's login form just now.
    Typed,
    /// Saved: the host's own Files login, a saved credential, a password
    /// manager item, or a key or agent somebody chose.
    Saved,
    /// Nothing saved, so the SSH agent was tried, as it always has been.
    Fallback,
}

impl LoginSource {
    fn reason(self) -> LoginReason {
        match self {
            LoginSource::Fallback => LoginReason::NoneSaved,
            LoginSource::Typed | LoginSource::Saved => LoginReason::Refused,
        }
    }
}

struct LoginPlan {
    auth: SshAuth,
    /// `None` means "the same user as here".
    user: Option<String>,
    source: LoginSource,
}

enum Planned {
    Ready(LoginPlan),
    /// The host's saved Files login wants a password and has none: ask for
    /// it without dialling anything.
    Ask {
        username: String,
    },
}

/// What an SSH sign in to a host was asked for, by the Files panel's connect
/// request or by the session terminal's. Holds no secret of its own except a
/// password the person typed into the Files panel's login form.
pub(crate) struct LoginAsk<'a> {
    pub host: &'a str,
    pub port: u16,
    pub username: &'a str,
    pub auth: AuthKind,
    pub key_path: Option<&'a str>,
    pub password: Option<&'a str>,
}

fn non_blank(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// How a person's Files panel signs in.
///
/// In order: a password typed into the panel; a saved SSH host's password
/// manager item; a VNC or RDP host's saved Files login (issue #135), from a
/// saved credential or from its own entry; and otherwise what the webview
/// chose, with the stored SSH secret and then the agent, as before.
async fn plan_login(
    app: &AppHandle,
    asker: &super::providers::Asker,
    config: &LoginAsk<'_>,
    saved: Option<&vnc_store::HostProfile>,
    route: Option<&FilesRoute>,
) -> Result<Planned, String> {
    let typed_user = non_blank(Some(config.username.to_string()));
    if let Some(password) = config.password {
        return Ok(Planned::Ready(LoginPlan {
            auth: SshAuth::Password(password.to_string()),
            user: typed_user,
            source: LoginSource::Typed,
        }));
    }
    let profile_id = saved.map(|p| p.id.as_str());

    // A saved SSH host whose saved credential is kept in a password manager
    // signs in with that item here too, as its terminal does, by the same rule
    // (`vnc_store::linked_vault_item`). Only for the panel's "stored" sign in:
    // a key file or an agent the person chose is theirs.
    if config.auth == AuthKind::Stored && route.is_none() {
        if let Some(login) =
            vault_ssh_login(app, asker, profile_id, config.host, config.port).await?
        {
            let (auth, user) = vault_sign_in(login);
            return Ok(Planned::Ready(LoginPlan {
                auth,
                // A user name the panel was given still comes first, as it
                // always has; the item's is next, then the same user as here.
                user: typed_user.or(user),
                source: LoginSource::Saved,
            }));
        }
    }

    if let (Some(profile), Some(route)) = (saved, route) {
        if let Some(login) = &route.login {
            return files_login_plan(app, asker, profile, route, login).await;
        }
    }

    // As before #135: what the webview chose, with the stored secret.
    let plan = match config.auth {
        AuthKind::Stored => match stored_ssh_secret(app, profile_id).await {
            Some(secret) => LoginPlan {
                auth: SshAuth::Password(secret),
                user: typed_user,
                source: LoginSource::Saved,
            },
            // Nothing saved: try the agent, which is the common case on a
            // developer machine, and ask if it cannot sign in.
            None => LoginPlan {
                auth: SshAuth::Agent,
                user: typed_user,
                source: LoginSource::Fallback,
            },
        },
        kind => LoginPlan {
            auth: build_auth(app, kind, config.key_path, profile_id).await?,
            user: typed_user,
            source: LoginSource::Saved,
        },
    };
    Ok(Planned::Ready(plan))
}

/// The plan for a VNC or RDP host with a saved Files login.
async fn files_login_plan(
    app: &AppHandle,
    asker: &super::providers::Asker,
    profile: &vnc_store::HostProfile,
    route: &FilesRoute,
    login: &crate::tunnel::FilesLogin,
) -> Result<Planned, String> {
    let state = app
        .try_state::<crate::state::AppState>()
        .ok_or("the credential store is not available")?;
    let store = state.store.clone();
    let credentials = state.credentials.clone();

    if let Some(credential_id) = login.credential_id.as_deref().filter(|id| !id.is_empty()) {
        let lookup = credential_id.to_string();
        let (store2, creds2) = (store.clone(), credentials.clone());
        let found =
            super::blocking(move || vnc_store::credential_ssh_login(&store2, &creds2, &lookup))
                .await?;
        match found {
            Some(mut cred) if cred.vault.is_some() => {
                // Kept in a password manager: the item is read now, checked
                // against the machine this transfer dials and the gateway it
                // goes through, by the same rule as every other connect.
                let as_ssh = vnc_store::HostProfile {
                    protocol: vnc_store::ProtocolKind::Ssh.as_str().to_string(),
                    credential_id: Some(credential_id.to_string()),
                    ..profile.clone()
                };
                let via = route
                    .via
                    .as_ref()
                    .map(|t| vnc_store::Via::new(t.gateway_host(&route.address), t.port));
                let linked = super::providers::linked_credentials(
                    app,
                    asker,
                    &as_ssh,
                    vnc_store::ProtocolKind::Ssh,
                    &route.address,
                    route.port,
                    Ok(via),
                )
                .await?;
                return Ok(match linked {
                    Some((stored, _gate)) => {
                        let (auth, user) = vault_sign_in(stored);
                        Planned::Ready(LoginPlan {
                            auth,
                            user,
                            source: LoginSource::Saved,
                        })
                    }
                    None => Planned::Ask {
                        username: cred.user.take().unwrap_or_default(),
                    },
                });
            }
            Some(mut cred) => {
                let user = cred.user.take();
                let secret = cred.secret.take();
                return Ok(match (cred.key_path.take(), secret) {
                    (Some(path), passphrase) => Planned::Ready(LoginPlan {
                        auth: SshAuth::KeyFile {
                            path: PathBuf::from(path),
                            passphrase,
                        },
                        user,
                        source: LoginSource::Saved,
                    }),
                    (None, Some(password)) => Planned::Ready(LoginPlan {
                        auth: SshAuth::Password(password),
                        user,
                        source: LoginSource::Saved,
                    }),
                    (None, None) => Planned::Ask {
                        username: user.unwrap_or_default(),
                    },
                });
            }
            None => {
                tracing::warn!(host = %profile.id, "the saved credential for this host's file transfer is gone; using its own login");
            }
        }
    }

    // The host's own Files login: the user name and secret saved under its id.
    let lookup = profile.id.clone();
    let own = super::blocking(move || credentials.load(&lookup))
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("could not load the saved file transfer login: {e}");
            None
        });
    let (user, secret) = match own {
        Some(mut own) => {
            let pair = (non_blank(own.sftp_user.take()), own.sftp_password.take());
            own.zeroize();
            pair
        }
        None => (None, None),
    };
    Ok(match login.auth {
        FilesAuth::Password => match secret {
            Some(password) => Planned::Ready(LoginPlan {
                auth: SshAuth::Password(password),
                user,
                source: LoginSource::Saved,
            }),
            None => Planned::Ask {
                username: user.unwrap_or_default(),
            },
        },
        FilesAuth::KeyFile => {
            let path = non_blank(login.key_path.clone())
                .ok_or("this host's file transfer signs in with a key file, but no key file is chosen. Pick one in the host's file transfer settings")?;
            Planned::Ready(LoginPlan {
                auth: SshAuth::KeyFile {
                    path: PathBuf::from(path),
                    passphrase: secret,
                },
                user,
                source: LoginSource::Saved,
            })
        }
        FilesAuth::Agent => Planned::Ready(LoginPlan {
            auth: SshAuth::Agent,
            user,
            source: LoginSource::Saved,
        }),
    })
}

/// Whether the host's Files login names a saved credential kept in a password
/// manager. A store that cannot be read says no, which only offers the save.
async fn files_login_in_vault(app: &AppHandle, route: &FilesRoute) -> bool {
    let Some(id) = route
        .login
        .as_ref()
        .and_then(|l| l.credential_id.clone())
        .filter(|id| !id.is_empty())
    else {
        return false;
    };
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return false;
    };
    let store = state.store.clone();
    super::blocking(move || store.get_credential(&id))
        .await
        .ok()
        .flatten()
        .is_some_and(|c| c.vault.is_some())
}

/// Save a Files login the person typed and chose to keep. With a `name`, as
/// a saved credential of that name that the host's Files login then names
/// (see [`save_login_as_credential`]). Without one, as an older webview
/// asks: the user name and password under the host's own id, and the host's
/// file transfer settings switched to that password. A failure is logged and
/// not returned: the transfer is already open, and the panel asks again next
/// time.
async fn remember_files_login(
    app: &AppHandle,
    profile: &vnc_store::HostProfile,
    user: &str,
    password: &str,
    name: Option<&str>,
) {
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return;
    };
    let store = state.store.clone();
    let credentials = state.credentials.clone();
    let host_id = profile.id.clone();
    let user = non_blank(Some(user.to_string()));
    let mut password = password.to_string();
    if let Some(name) = name {
        let name = name.to_string();
        let made = super::blocking(move || {
            let made =
                save_login_as_credential(&store, &credentials, &host_id, &name, user, &password);
            password.zeroize();
            made
        })
        .await;
        match made {
            Ok(cred) => {
                tracing::info!(
                    host = %profile.id,
                    credential = %cred.id,
                    "saved the file transfer login as a saved credential"
                );
                announce_hosts_changed(app);
            }
            Err(e) => tracing::warn!(
                host = %profile.id,
                "could not save the file transfer login as a saved credential: {e}"
            ),
        }
        return;
    }
    let saved = super::blocking(move || {
        let mut entry = credentials
            .load(&host_id)
            .ok()
            .flatten()
            .unwrap_or_default();
        entry.sftp_user = user;
        entry.sftp_password = Some(std::mem::take(&mut password));
        let written = credentials.save(&host_id, &entry);
        entry.zeroize();
        written?;
        // Re-read, so a change saved in the editor meanwhile is kept.
        if let Some(mut host) = store.get_host(&host_id)? {
            host.ssh_tunnel = Some(remembered_tunnel_blob(host.ssh_tunnel.as_deref(), None));
            store.save_host(&host)?;
        }
        Ok::<(), vnc_store::Error>(())
    })
    .await;
    match saved {
        Ok(()) => {
            tracing::info!(host = %profile.id, "saved the file transfer login");
            announce_hosts_changed(app);
        }
        Err(e) => tracing::warn!(host = %profile.id, "could not save the file transfer login: {e}"),
    }
}

/// Every window re-reads its hosts and saved credentials. The library keeps
/// its own copy of each host, and a host saved from that copy after the
/// Files panel linked a login would otherwise drop the link.
pub const HOSTS_CHANGED_EVENT: &str = "deskvnc://hosts-changed";

fn announce_hosts_changed(app: &AppHandle) {
    if let Err(e) = app.emit(HOSTS_CHANGED_EVENT, ()) {
        tracing::debug!("could not announce the host change: {e}");
    }
}

/// A typed Files login made into a password credential named `name`, and the
/// host's Files login pointed at it (issue #135). The credential is written
/// by the same function as one made in Preferences, so its password goes to
/// the keychain or the encrypted file like any other. While the encrypted
/// file is locked the row is saved and the password waits for the unlock;
/// the host is linked all the same. The host's own `sftpUser` and
/// `sftpPassword` are left alone: the link is what is read from now on.
fn save_login_as_credential(
    store: &vnc_store::Store,
    creds: &vnc_store::CredentialStore,
    host_id: &str,
    name: &str,
    user: Option<String>,
    password: &str,
) -> Result<vnc_store::CredentialProfile, vnc_store::Error> {
    let profile = vnc_store::CredentialProfile {
        name: name.trim().to_string(),
        kind: vnc_store::CredentialKind::Password.as_str().to_string(),
        username: user,
        ..Default::default()
    };
    let saved = match vnc_store::save_credential_profile(store, creds, &profile, Some(password)) {
        Ok(saved) => saved,
        Err(vnc_store::Error::Locked) => store
            .get_credential(&profile.id)?
            .ok_or(vnc_store::Error::Locked)?,
        Err(e) => return Err(e),
    };
    if let Some(mut host) = store.get_host(host_id)? {
        host.ssh_tunnel = Some(remembered_tunnel_blob(
            host.ssh_tunnel.as_deref(),
            Some(&saved.id),
        ));
        store.save_host(&host)?;
    }
    Ok(saved)
}

/// The tunnel blob with its Files login set to "the saved password", or to
/// the saved credential `credential_id` names: the rest of the blob, and the
/// login's port, as they were. A blob that is not a JSON object is replaced
/// by one holding only the login, which is what a host with no tunnel
/// settings at all gets.
fn remembered_tunnel_blob(raw: Option<&str>, credential_id: Option<&str>) -> String {
    let mut blob = raw
        .and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}));
    let port = blob
        .get("files")
        .and_then(|f| f.get("port"))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    blob["files"] = json!({
        "port": port,
        "auth": "password",
        "keyPath": null,
        "credentialId": credential_id,
    });
    blob.to_string()
}

/// Close the sidecar and cancel anything still in flight.
#[tauri::command]
pub async fn files_disconnect(
    state: State<'_, FilesState>,
    session_id: String,
) -> Result<(), String> {
    disconnect_entry(&state, &session_id).await;
    Ok(())
}

#[tauri::command]
pub async fn files_status(
    state: State<'_, FilesState>,
    session_id: String,
) -> Result<FilesStatus, String> {
    match state.sessions.lock().get(&session_id) {
        Some(entry) => Ok(FilesStatus {
            connected: true,
            host: Some(entry.sftp.host().to_string()),
            port: Some(entry.sftp.port()),
            username: Some(entry.sftp.username().to_string()),
            home: Some(entry.home.clone()),
            active_transfers: entry.queue.live(),
            queue_limit: entry.queue.limit(),
        }),
        None => Ok(FilesStatus {
            connected: false,
            host: None,
            port: None,
            username: None,
            home: None,
            active_transfers: 0,
            queue_limit: MAX_CONCURRENT_TRANSFERS,
        }),
    }
}

// ---------------------------------------------------------------------------
// Commands, remote browsing
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn files_home(
    state: State<'_, FilesState>,
    session_id: String,
) -> Result<String, String> {
    let entry = state.entry(&session_id)?;
    entry.sftp.home_dir().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn files_list(
    state: State<'_, FilesState>,
    session_id: String,
    path: String,
) -> Result<Vec<RemoteEntry>, String> {
    let entry = state.entry(&session_id)?;
    entry.sftp.list_dir(&path).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn files_mkdir(
    state: State<'_, FilesState>,
    session_id: String,
    path: String,
) -> Result<(), String> {
    let entry = state.entry(&session_id)?;
    entry.sftp.mkdir(&path).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn files_remove(
    state: State<'_, FilesState>,
    session_id: String,
    path: String,
    recursive: Option<bool>,
) -> Result<(), String> {
    let entry = state.entry(&session_id)?;
    entry
        .sftp
        .remove(&path, recursive.unwrap_or(false))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn files_rename(
    state: State<'_, FilesState>,
    session_id: String,
    from: String,
    to: String,
) -> Result<(), String> {
    let entry = state.entry(&session_id)?;
    entry
        .sftp
        .rename(&from, &to)
        .await
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Commands, transfers
// ---------------------------------------------------------------------------

/// Queue an upload of each local path into `remoteDir`. Returns one transfer
/// id per path; progress arrives on `files://event`.
#[tauri::command]
pub async fn files_upload(
    app: AppHandle,
    state: State<'_, FilesState>,
    session_id: String,
    local_paths: Vec<String>,
    remote_dir: String,
) -> Result<Vec<String>, String> {
    let entry = state.entry(&session_id)?;
    if local_paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut ids = Vec::with_capacity(local_paths.len());
    for local in local_paths {
        let local = PathBuf::from(&local);
        if !local.is_absolute() {
            return Err(format!("local path must be absolute: {}", local.display()));
        }
        if !local.exists() {
            return Err(format!("no such file: {}", local.display()));
        }
        let id = uuid::Uuid::new_v4().to_string();
        spawn_transfer(
            app.clone(),
            entry.clone(),
            session_id.clone(),
            id.clone(),
            Job::Upload {
                local,
                remote_dir: remote_dir.clone(),
            },
        );
        ids.push(id);
    }
    Ok(ids)
}

/// Queue a download of each remote path into `localDir`.
///
/// `localDir` must be a directory the user picked (native dialog). Every
/// destination underneath it is built with `vnc_files::path::local_destination`,
/// so a hostile listing cannot escape it.
#[tauri::command]
pub async fn files_download(
    app: AppHandle,
    state: State<'_, FilesState>,
    session_id: String,
    remote_paths: Vec<String>,
    local_dir: String,
) -> Result<Vec<String>, String> {
    let entry = state.entry(&session_id)?;
    let local_dir = PathBuf::from(&local_dir);
    if !local_dir.is_absolute() {
        return Err("the download directory must be an absolute path".into());
    }
    if !local_dir.is_dir() {
        return Err(format!("not a directory: {}", local_dir.display()));
    }
    // Reject the whole batch before a single byte moves if any path is unsafe.
    let remote_paths =
        vnc_files::transfer::validate_remote_batch(&remote_paths).map_err(|e| e.to_string())?;

    let mut ids = Vec::with_capacity(remote_paths.len());
    for remote in remote_paths {
        let id = uuid::Uuid::new_v4().to_string();
        spawn_transfer(
            app.clone(),
            entry.clone(),
            session_id.clone(),
            id.clone(),
            Job::Download {
                remote,
                local_dir: local_dir.clone(),
            },
        );
        ids.push(id);
    }
    Ok(ids)
}

/// Cancel one queued or running transfer.
#[tauri::command]
pub async fn files_cancel(
    state: State<'_, FilesState>,
    session_id: String,
    transfer_id: String,
) -> Result<bool, String> {
    let entry = state.entry(&session_id)?;
    Ok(entry.queue.cancel(&transfer_id))
}

// ---------------------------------------------------------------------------
// Commands, local pane
// ---------------------------------------------------------------------------

/// The local home directory, where the left-hand pane opens.
#[tauri::command]
pub async fn files_local_home(app: AppHandle) -> Result<String, String> {
    let home = app.path().home_dir().map_err(|e| e.to_string())?;
    Ok(home.to_string_lossy().to_string())
}

/// List a local directory. Narrow by design: the Tauri fs plugin stays off
/// (PRD/08 §4), so this is the only local read path the webview has.
#[tauri::command]
pub async fn files_local_list(
    app: AppHandle,
    path: Option<String>,
) -> Result<Vec<LocalEntry>, String> {
    // On Windows the root `/` (or `\`) is the list of drives (issue #153):
    // a Windows path has no single root above `C:\` and `D:\`.
    if cfg!(windows) && matches!(path.as_deref(), Some("/" | "\\")) {
        return Ok(drive_entries(present_drives()));
    }
    let dir = match path {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => app.path().home_dir().map_err(|e| e.to_string())?,
    };
    let dir = if dir.is_absolute() {
        dir
    } else {
        return Err("path must be absolute".into());
    };

    let entries = tokio::task::spawn_blocking(move || read_local_dir(&dir))
        .await
        .map_err(|e| e.to_string())??;
    Ok(entries)
}

#[tauri::command]
pub async fn files_local_mkdir(path: String) -> Result<(), String> {
    let path = guard_local_path(&path)?;
    tokio::fs::create_dir(&path)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[tauri::command]
pub async fn files_local_rename(from: String, to: String) -> Result<(), String> {
    let from = guard_local_path(&from)?;
    let to = guard_local_path(&to)?;
    tokio::fs::rename(&from, &to)
        .await
        .map_err(|e| format!("{}: {e}", from.display()))
}

#[tauri::command]
pub async fn files_local_remove(path: String, recursive: Option<bool>) -> Result<(), String> {
    let path = guard_local_path(&path)?;
    let meta = tokio::fs::symlink_metadata(&path)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let result = if meta.is_dir() {
        if recursive.unwrap_or(false) {
            tokio::fs::remove_dir_all(&path).await
        } else {
            tokio::fs::remove_dir(&path).await
        }
    } else {
        tokio::fs::remove_file(&path).await
    };
    result.map_err(|e| format!("{}: {e}", path.display()))
}

// ---------------------------------------------------------------------------
// The agent plane's half (PRDAgentPlug/02 §5.2, `files.read` / `files.write`)
// ---------------------------------------------------------------------------

/// Which port the sidecar dials when nothing has said otherwise.
///
/// A VNC or RDP session's own port says nothing about SSH, so a machine opened
/// on 5900 is still asked for SFTP on 22. An SSH session is the one case where
/// the session already names the right port, and that case is handled by
/// reading it off the entry rather than by assuming this constant.
const AGENT_SSH_PORT: u16 = vnc_files::DEFAULT_SSH_PORT;

/// A file operation on a Boundary session, over the session's own
/// connection rather than SFTP. The ask comes back untouched when the session
/// is not a Boundary one, so the caller goes on to the sidecar with it.
///
/// A Boundary computer is reached by its ID through a relay, and usually runs
/// no SSH server an agent could dial, so there is no sidecar to fall back to
/// and none is tried: a refusal here says why in the person's own terms.
async fn serve_boundary(
    app: &AppHandle,
    session_id: &str,
    ask: FileAsk,
) -> Result<Result<FileAnswer, FileRefusal>, FileAsk> {
    use boundary_session::tools::{Reply, Request};
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return Err(ask);
    };
    let boundary = state
        .sessions
        .lock()
        .get(session_id)
        .is_some_and(|entry| entry.protocol() == remote_core::ProtocolKind::Boundary);
    if !boundary {
        return Err(ask);
    }
    let Some(client) = state.protocols.boundary.tools(session_id) else {
        return Ok(Err(FileRefusal::unavailable(boundary_driver::TOO_OLD)));
    };
    if !client.allowed() {
        return Ok(Err(FileRefusal::unavailable(boundary_driver::NOT_ALLOWED)));
    }
    let (request, body) = match ask {
        FileAsk::Home => (Request::Home, Vec::new()),
        FileAsk::List { path } => (Request::List { path }, Vec::new()),
        FileAsk::Get {
            path,
            offset,
            length,
        } => (
            Request::Get {
                path,
                offset,
                length: length as u64,
            },
            Vec::new(),
        ),
        FileAsk::Put {
            path,
            offset,
            bytes,
            mode,
        } => (Request::Put { path, offset, mode }, bytes),
        FileAsk::Mkdir { path } => (Request::Mkdir { path }, Vec::new()),
        FileAsk::Remove { path, recursive } => (Request::Remove { path, recursive }, Vec::new()),
        FileAsk::Rename { from, to } => (Request::Rename { from, to }, Vec::new()),
    };
    let reply = client
        .call(&request, &body, Duration::from_secs(100))
        .await
        .map_err(|e| {
            FileRefusal::failed(format!(
                "the Boundary session did not carry that file operation: {e:#}. It may have run on the far side; check with a listing before writing again"
            ))
        });
    Ok(reply.and_then(|(reply, bytes)| match reply {
        Reply::Path(path) => Ok(FileAnswer::Path(path)),
        Reply::Listing { path, entries } => Ok(FileAnswer::Listing {
            path,
            entries: entries
                .into_iter()
                .map(|e| vnc_files::RemoteEntry {
                    name: e.name,
                    path: e.path,
                    is_dir: e.is_dir,
                    size: e.size,
                    modified: e.modified,
                    mode: e.mode,
                    is_symlink: e.is_symlink,
                })
                .collect(),
        }),
        Reply::Window { path, offset, size } => Ok(FileAnswer::Window {
            path,
            offset,
            bytes,
            size,
        }),
        Reply::Wrote {
            path,
            offset,
            written,
            size,
        } => Ok(FileAnswer::Wrote {
            path,
            offset,
            written,
            size,
        }),
        Reply::Refused(why) => Err(FileRefusal::unavailable(why)),
        Reply::Failed(why) => Err(FileRefusal::failed(why)),
        Reply::Ran { .. } => Err(FileRefusal::failed(
            "the computer answered a file operation with a command's result, so nothing is reported rather than a guess",
        )),
    }))
}

/// Serve one file operation for the agent plane, connecting the sidecar if
/// this session has not needed one yet.
///
/// This is the whole of what `crate::agent::server`'s `files.*` verbs reach.
/// It lives here rather than there for the reason the plane's `Ctx` gives:
/// nothing under `crate::agent` names a Tauri type, and `FilesState` is Tauri
/// state. The plane holds a closure into this function and knows nothing else
/// about the sidecar.
///
/// # Errors
///
/// A [`FileRefusal`] tagged `FILES_UNAVAILABLE` when there is no sidecar to be
/// had on that machine, which is a fact about the machine rather than about
/// the call, or `FILES_FAILED` when the sidecar is up and refused this path.
pub async fn serve_agent(
    app: &AppHandle,
    session_id: &str,
    ask: FileAsk,
) -> Result<FileAnswer, FileRefusal> {
    let ask = match serve_boundary(app, session_id, ask).await {
        Ok(answer) => return answer,
        Err(ask) => ask,
    };
    let entry = agent_sidecar(app, session_id).await?;
    let sftp = &entry.sftp;
    match ask {
        FileAsk::Home => sftp
            .home_dir()
            .await
            .map(FileAnswer::Path)
            .map_err(sidecar_failed),
        FileAsk::List { path } => {
            // Resolved before the listing rather than after, so the `path` on
            // the answer is the absolute one the entries hang off and an agent
            // that asked for `~` learns what `~` actually was.
            let resolved = sftp.resolve(&path).await.map_err(sidecar_failed)?;
            let entries = sftp.list_dir(&resolved).await.map_err(sidecar_failed)?;
            Ok(FileAnswer::Listing {
                path: resolved,
                entries,
            })
        }
        FileAsk::Get {
            path,
            offset,
            length,
        } => {
            let resolved = sftp.resolve(&path).await.map_err(sidecar_failed)?;
            let window = sftp
                .read_at(&resolved, offset, length)
                .await
                .map_err(sidecar_failed)?;
            Ok(FileAnswer::Window {
                path: resolved,
                offset,
                bytes: window.bytes,
                size: window.size,
            })
        }
        FileAsk::Put {
            path,
            offset,
            bytes,
            mode,
        } => {
            let written = bytes.len() as u64;
            let size = sftp
                .write_at(&path, offset, &bytes, mode)
                .await
                .map_err(sidecar_failed)?;
            // Resolved AFTER the write, deliberately: a path that does not
            // exist yet cannot be canonicalised, and the whole point of a put
            // is that the file usually does not exist yet.
            let path = sftp.resolve(&path).await.unwrap_or(path);
            Ok(FileAnswer::Wrote {
                path,
                offset,
                written,
                size,
            })
        }
        FileAsk::Mkdir { path } => {
            sftp.mkdir(&path).await.map_err(sidecar_failed)?;
            Ok(FileAnswer::Path(sftp.resolve(&path).await.unwrap_or(path)))
        }
        FileAsk::Remove { path, recursive } => {
            // Resolved first, because after the remove there is nothing left
            // to resolve and the answer would have to echo back the caller's
            // own spelling of a path that is now gone.
            let resolved = sftp.resolve(&path).await.map_err(sidecar_failed)?;
            sftp.remove(&resolved, recursive)
                .await
                .map_err(sidecar_failed)?;
            Ok(FileAnswer::Path(resolved))
        }
        FileAsk::Rename { from, to } => {
            sftp.rename(&from, &to).await.map_err(sidecar_failed)?;
            Ok(FileAnswer::Path(sftp.resolve(&to).await.unwrap_or(to)))
        }
    }
}

/// The sidecar for this session, opened now if it was not open already.
///
/// **Lazily, and on purpose.** A separate connect verb on the plane would be a
/// round trip an agent has to know to make, and an agent that does not know to
/// make it reads a refusal, guesses, and burns a turn. The Files panel gets
/// the same treatment: it connects when it opens rather than making anybody
/// press a button.
///
/// Two host-key outcomes are hard stops here where the panel prompts, and that
/// asymmetry is the point. Trust on first use means a PERSON looks at a
/// fingerprint and accepts it. An agent cannot do that on somebody's behalf,
/// so an unknown key is refused with the fingerprint in the sentence and the
/// repair named, and a CHANGED key is refused the way it is refused everywhere
/// else in this product, with no way to continue.
async fn agent_sidecar(app: &AppHandle, session_id: &str) -> Result<Arc<FilesEntry>, FileRefusal> {
    let state = app
        .try_state::<FilesState>()
        .ok_or_else(|| FileRefusal::unavailable("this build has no file-transfer state"))?;
    // Including one a PERSON opened by using the Files panel on this session.
    // One sidecar per session and not one per party: a second SSH connection
    // to the same machine would be a second host-key check, a second
    // authentication and a second thing to close, all to reach the same disk.
    if let Ok(existing) = state.entry(session_id) {
        return Ok(existing);
    }

    // The endpoint comes from the SESSION and never from the agent. That is
    // `00 R19` on this path: an agent names a machine it is already attached
    // to and the shell decides which address, which port and which credential
    // that means, exactly as `limb.open` refuses an arbitrary address.
    let (address, port, profile_id, window_label, ssh_settings) = {
        let app_state = app
            .try_state::<crate::state::AppState>()
            .ok_or_else(|| FileRefusal::unavailable("this build has no session registry"))?;
        let sessions = app_state.sessions.lock();
        let entry = sessions.get(session_id).ok_or_else(|| {
            FileRefusal::unavailable(format!(
                "there is no session {session_id} in DeskVNCViewer, so there is no machine to open a file transfer to. Call limb.list for the sessions that exist"
            ))
        })?;
        // An SSH session already names the port SFTP rides on.
        //
        // Anything else is on a port that says nothing about SSH, and 22 is
        // only the right guess when nobody has said otherwise. Somebody who
        // reaches a machine over SSH on another port has usually SAVED that:
        // the host library is keyed on address and protocol, so a VNC session
        // to a machine can ask whether a person already recorded how to SSH to
        // the same one. Without this the sidecar dialled 22 on a machine whose
        // SSH is on 2222, offered the VNC profile's credential to it, and
        // refused with "no ssh agent is available" while a working SSH profile
        // for that exact address sat in the library unused.
        //
        // This is still `00 R19`: the agent names a machine it is attached to
        // and the shell decides what that means. The lookup reads the person's
        // own saved configuration, never anything the agent supplied.
        let ssh_profile = if entry.protocol() == vnc_core::ProtocolKind::Ssh {
            None
        } else {
            app_state.store.list_hosts().ok().and_then(|hosts| {
                hosts.into_iter().find(|h| {
                    h.protocol == vnc_core::ProtocolKind::Ssh.as_str()
                        && h.address
                            .trim()
                            .trim_end_matches('.')
                            .eq_ignore_ascii_case(entry.address.trim().trim_end_matches('.'))
                })
            })
        };
        // The saved SSH host also says how it signs in: its terminal may use
        // a key file, which the sidecar has to use too.
        let (port, profile_id, ssh_settings) =
            match (entry.protocol() == vnc_core::ProtocolKind::Ssh, ssh_profile) {
                (true, _) => (
                    entry.port,
                    entry.profile_id.clone(),
                    entry
                        .profile_id
                        .as_deref()
                        .and_then(|id| app_state.store.get_host(id).ok().flatten())
                        .and_then(|host| {
                            vnc_store::effective_ssh_settings(&app_state.store, &host)
                        }),
                ),
                // The saved SSH host carries both halves: the port it listens on
                // and the credential recorded against it. Taking the port without
                // the profile would authenticate the wrong machine's password at
                // the right door.
                (false, Some(ssh)) => (
                    ssh.port,
                    Some(ssh.id.clone()),
                    vnc_store::effective_ssh_settings(&app_state.store, &ssh),
                ),
                (false, None) => (AGENT_SSH_PORT, entry.profile_id.clone(), None),
            };
        (
            entry.address.clone(),
            port,
            profile_id,
            entry.window_label.clone(),
            ssh_settings,
        )
    };

    let (auth_kind, key_path) = sidecar_sign_in(ssh_settings.as_deref());
    // A host whose saved credential is kept in a password manager signs in
    // with that item, the way its terminal does. Otherwise the sidecar took
    // the user name the host saved for itself, so a host whose terminal signed
    // in as the vault's `ops` had its files opened as somebody else, or not at
    // all. `auth_kind` comes from the effective settings, so a saved SSH key
    // credential has already made this a key file sign in, and a vault
    // credential (always a password one) a stored one.
    let linked = if auth_kind == AuthKind::Stored {
        // An agent's sidecar: nobody started this, so nobody is asked. A
        // locked provider or an item for another host fails it.
        vault_ssh_login(
            app,
            &super::providers::Asker::Agent,
            profile_id.as_deref(),
            &address,
            port,
        )
        .await
        .map_err(FileRefusal::unavailable)?
    } else {
        None
    };
    let (auth, username) = match linked {
        Some(login) => {
            let (auth, user) = vault_sign_in(login);
            let username = match user {
                Some(user) => user,
                None => local_username().map_err(FileRefusal::unavailable)?,
            };
            (auth, username)
        }
        None => {
            let auth = build_auth(app, auth_kind, key_path.as_deref(), profile_id.as_deref())
                .await
                .map_err(FileRefusal::unavailable)?;
            // The user saved on the host, as its terminal signs in, and
            // otherwise the same user as here.
            let username = match stored_ssh_user(app, profile_id.as_deref()).await {
                Some(user) => user,
                None => local_username().map_err(FileRefusal::unavailable)?,
            };
            (auth, username)
        }
    };
    let cfg = FileTransferConfig {
        ssh: SshConfig {
            host: address.clone(),
            port,
            username,
            auth,
            connect_timeout_ms: 15_000,
        },
        default_remote_dir: None,
        conflict: vnc_files::ConflictPolicy::Overwrite,
    };

    let pins = state.host_keys.clone();
    let session = match SftpSession::connect(cfg, pins.clone()).await {
        Ok(session) => session,
        Err(FilesError::HostKeyUnknown {
            host,
            port,
            key_type,
            fingerprint,
        }) => {
            return Err(FileRefusal::unavailable(format!(
                "the SSH host key for {host}:{port} has never been trusted on this machine ({key_type} {fingerprint}). Trust on first use means a PERSON looks at that fingerprint and accepts it, and an agent cannot accept it on their behalf. Nothing was transferred. Ask the user to open the Files panel for that machine once in DeskVNCViewer and accept the key, then call this again"
            )))
        }
        Err(FilesError::HostKeyChanged {
            host,
            port,
            expected,
            actual,
        }) => {
            tracing::error!(%host, port, "ssh host key CHANGED, refusing an agent file transfer");
            return Err(FileRefusal::unavailable(format!(
                "the SSH host key for {host}:{port} CHANGED: it was {expected} and it is now {actual}. This is a hard stop with no way to continue, here and in the Files panel alike, because the machine answering on that address may not be the machine somebody trusted. Nothing was transferred and nothing will be until a person investigates it"
            )))
        }
        Err(e) => {
            return Err(FileRefusal::unavailable(format!(
                "no SFTP sidecar could be opened to {address}:{port}: {e}. File transfer rides SSH on a second connection, so a machine with no SSH server, or one this app cannot authenticate to, has no file transfer at all however well its screen works. Nothing was transferred. Copying over an SSH command with limb.exec is the other way to move a file"
            )))
        }
    };

    pins.lock().touch(&address, port, now_secs());
    state.persist_pins();

    let home = session.home_dir().await.unwrap_or_else(|_| ".".to_string());
    let entry = Arc::new(FilesEntry {
        sftp: Arc::new(session),
        queue: Arc::new(TransferQueue::new(MAX_CONCURRENT_TRANSFERS)),
        // The session's own window, so a transfer the agent starts shows its
        // progress where a person watching that machine would look for it.
        window_label,
        home,
        via: None,
    });

    // Two file verbs arriving at once on a session with no sidecar both get
    // here, and one of them wins. The loser drops its connection rather than
    // replacing the winner's, which closes it: `SftpSession` holds the russh
    // handle and dropping that tears the transport down under the channel.
    // The alternative, inserting unconditionally, would leave the first
    // connection open with nothing holding it and no way to close it.
    let mut sessions = state.sessions.lock();
    match sessions.get(session_id) {
        Some(won) => Ok(won.clone()),
        None => {
            sessions.insert(session_id.to_string(), entry.clone());
            drop(sessions);
            tracing::info!(session = %session_id, endpoint = %format!("{address}:{port}"), "sftp sidecar opened for an agent");
            Ok(entry)
        }
    }
}

/// How an agent's sidecar signs in, read from the saved SSH host's settings,
/// so it makes the same first choice the terminal on that host does
/// (`ssh-core`'s options): the key file when one is set, the agent when the
/// host says agent. A host with no SSH settings, which is every VNC host, or
/// settings that will not parse, keeps the stored secret and then the agent.
fn sidecar_sign_in(ssh_settings: Option<&str>) -> (AuthKind, Option<String>) {
    use remote_core::options::SshAuthKind;
    let Ok(Some(settings)) = vnc_store::SshSettings::parse(ssh_settings) else {
        return (AuthKind::Stored, None);
    };
    let key_path = settings
        .options
        .key_path
        .filter(|path| !path.trim().is_empty());
    match (settings.options.auth, key_path) {
        (SshAuthKind::Password, _) => (AuthKind::Stored, None),
        (SshAuthKind::KeyFile, Some(path)) => (AuthKind::KeyFile, Some(path)),
        _ => (AuthKind::Agent, None),
    }
}

/// Whether a file transfer may sign in with this profile's vault item at all.
///
/// Only an SSH host that names a saved credential: a file transfer is an SSH
/// sign in, and the item a VNC or RDP host's credential is kept in is that
/// protocol's account, not the machine's SSH one. Whether the credential is
/// kept in a password manager is `vnc_store::linked_vault_item`'s to decide,
/// which `linked_credentials` asks.
fn files_may_use_link(profile: &vnc_store::HostProfile) -> bool {
    profile.protocol_kind() == Some(vnc_store::ProtocolKind::Ssh)
        && profile
            .credential_id
            .as_deref()
            .is_some_and(|id| !id.is_empty())
}

/// The vault item's sign in for a file transfer to `profile_id`, or `None`
/// when that host does not sign in from a password manager.
///
/// An error is the connect's error, for the reason `linked_credentials`
/// gives: a host whose credential is kept in an item that cannot be read must
/// not quietly sign in with something else. For a person (`asker`), a locked
/// vault opens its unlock window over theirs; an agent is never asked. The item
/// is checked against `address` and `port`, the ones this transfer dials.
async fn vault_ssh_login(
    app: &AppHandle,
    asker: &super::providers::Asker,
    profile_id: Option<&str>,
    address: &str,
    port: u16,
) -> Result<Option<vnc_store::StoredCredentials>, String> {
    let Some(profile_id) = profile_id else {
        return Ok(None);
    };
    // No library means no saved host to be linked, the same as an ad hoc
    // connect: `build_auth` then reports what it always has.
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return Ok(None);
    };
    let store = state.store.clone();
    let lookup = profile_id.to_string();
    let profile = super::blocking(move || store.get_host(&lookup)).await?;
    match profile {
        Some(profile) if files_may_use_link(&profile) => {
            // A file transfer dials the host itself, through no gateway, and
            // does not reconnect on its own, so the reconnect gate is unused.
            Ok(super::providers::linked_credentials(
                app,
                asker,
                &profile,
                vnc_store::ProtocolKind::Ssh,
                address,
                port,
                Ok(None),
            )
            .await?
            .map(|(stored, _gate)| stored))
        }
        _ => Ok(None),
    }
}

/// How a file transfer signs in from a vault item: its password, and its user
/// name when it has one (none means "the same user as here", as everywhere
/// else). An item with no password leaves the agent, which is what a host
/// with nothing saved has always fallen back to. Nothing comes from what
/// DeskVNC saved: for such a host that is another account.
fn vault_sign_in(login: vnc_store::StoredCredentials) -> (SshAuth, Option<String>) {
    let user = login.ssh_user.filter(|user| !user.trim().is_empty());
    let auth = match login.ssh_password {
        Some(password) => SshAuth::Password(password),
        None => SshAuth::Agent,
    };
    (auth, user)
}

/// The saved host `profile_id` when it lives at `host`, and nothing otherwise.
///
/// The Files panel, the terminal and the WSL Detect button all name a host
/// profile for its stored SSH secret and an address to dial, both from the
/// webview. The secret is only for the saved host's own address, so a
/// mismatch drops the profile and the connect goes on without stored
/// secrets: the agent, or a key file with no passphrase, and otherwise a
/// failed sign in. That is gentler than a refusal on purpose, because the
/// host editor's Detect button sends the address field as typed, and a host
/// whose address is being changed should not have its old password sent to
/// the new one before anybody pressed Save.
///
/// The port is not compared. These side channels ride SSH on the saved
/// tunnel port or 22, never on the profile's own VNC or RDP port, and the
/// address is what decides which machine receives the secret.
async fn saved_host_for_address(
    app: &AppHandle,
    profile_id: Option<&str>,
    host: &str,
) -> Option<vnc_store::HostProfile> {
    let profile_id = profile_id?;
    let state = app.try_state::<crate::state::AppState>()?;
    let store = state.store.clone();
    let lookup = profile_id.to_string();
    let saved = super::blocking(move || store.get_host(&lookup))
        .await
        .ok()??;
    if profile_matches_address(&saved, host) {
        Some(saved)
    } else {
        tracing::warn!(
            profile = %profile_id,
            "a saved host's SSH secret was asked for at another address; connecting without it"
        );
        None
    }
}

fn profile_matches_address(profile: &vnc_store::HostProfile, host: &str) -> bool {
    super::session::same_address(&profile.address, host)
}

/// The SSH user saved for a host profile, when somebody typed one.
async fn stored_ssh_user(app: &AppHandle, profile_id: Option<&str>) -> Option<String> {
    let profile_id = profile_id?;
    let state = app.try_state::<crate::state::AppState>()?;
    let credentials = state.credentials.clone();
    let store = state.store.clone();
    let lookup = profile_id.to_string();
    match super::blocking(move || {
        vnc_store::resolve_host_credentials(&store, &credentials, &lookup)
    })
    .await
    {
        Ok(Some(stored)) => stored.ssh_user.filter(|user| !user.trim().is_empty()),
        _ => None,
    }
}

/// The sidecar answered and refused. Its own sentence, unedited: it is the
/// party that knows whether that was a missing file, a permission or a full
/// disk, and rewriting it here would lose the only detail worth having.
fn sidecar_failed(error: FilesError) -> FileRefusal {
    FileRefusal::failed(error.to_string())
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

enum Job {
    Upload { local: PathBuf, remote_dir: String },
    Download { remote: String, local_dir: PathBuf },
}

/// Register, queue and run one transfer, forwarding its events to the
/// session's window.
fn spawn_transfer(
    app: AppHandle,
    entry: Arc<FilesEntry>,
    session_id: String,
    id: String,
    job: Job,
) {
    let cancel = entry.queue.register(&id);
    let (tx, mut rx) = mpsc::channel::<TransferEvent>(64);

    // Event pump: TransferEvent -> `files://event` on the session window.
    let window_label = entry.window_label.clone();
    let queue = entry.queue.clone();
    let event_session = session_id.clone();
    let event_id = id.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(event) = rx.recv().await {
            let terminal = event.is_terminal();
            match serde_json::to_value(&event) {
                Ok(mut value) => {
                    if let Some(map) = value.as_object_mut() {
                        map.insert("sessionId".into(), json!(event_session));
                    }
                    let _ = app.emit_to(&window_label, "files://event", value);
                }
                Err(e) => tracing::warn!("could not serialize transfer event: {e}"),
            }
            if terminal {
                queue.finish(&event_id);
            }
        }
    });

    // Worker: hold a queue slot for the whole item, so a folder tree occupies
    // one slot however many files it contains (PRD/08 §3.3).
    tauri::async_runtime::spawn(async move {
        let _permit = entry.queue.acquire().await;
        let result = match job {
            Job::Upload { local, remote_dir } => {
                entry
                    .sftp
                    .upload(&local, &remote_dir, id.clone(), tx, cancel)
                    .await
            }
            Job::Download { remote, local_dir } => {
                entry
                    .sftp
                    .download(&remote, &local_dir, id.clone(), tx, cancel)
                    .await
            }
        };
        if let Err(e) = result {
            // The failure event was already emitted by the transfer itself.
            tracing::warn!(transfer = %id, "transfer failed: {e}");
        }
    });
}

async fn disconnect_entry(state: &FilesState, session_id: &str) {
    let entry = state.sessions.lock().remove(session_id);
    let Some(entry) = entry else { return };
    entry.queue.cancel_all();
    // Give in-flight chunk loops a beat to notice the cancellation before the
    // transport goes away, so they emit `cancelled` rather than an i/o error.
    tokio::time::sleep(Duration::from_millis(50)).await;
    if let Some(session) = Arc::into_inner(entry) {
        if let Some(sftp) = Arc::into_inner(session.sftp) {
            let _ = sftp.close().await;
        }
        // The gateway connection this sidecar went through is its own, never
        // the desktop session's, so closing it disturbs nothing else.
        if let Some(via) = session.via {
            via.close().await;
        }
    }
}

/// Build the auth method **in Rust**. The webview picks a kind; the secret
/// comes from the keychain here and never travels back out. Shared with the
/// SSH tunnel (`crate::tunnel`), which authenticates exactly like the sidecar.
pub(crate) async fn build_auth(
    app: &AppHandle,
    auth: AuthKind,
    key_path: Option<&str>,
    profile_id: Option<&str>,
) -> Result<SshAuth, String> {
    match auth {
        AuthKind::Agent => Ok(SshAuth::Agent),
        AuthKind::KeyFile => {
            let path = key_path.ok_or("key-file authentication needs a keyPath")?;
            let passphrase = stored_ssh_secret(app, profile_id).await;
            Ok(SshAuth::KeyFile {
                path: PathBuf::from(path),
                passphrase,
            })
        }
        AuthKind::Stored => match stored_ssh_secret(app, profile_id).await {
            Some(secret) => Ok(SshAuth::Password(secret)),
            // Nothing saved: fall back to the agent rather than failing, which
            // is the common case on a developer machine.
            None => Ok(SshAuth::Agent),
        },
    }
}

/// Load the SSH passphrase saved for a host profile (blocking keychain IO on a
/// blocking thread, exactly like `connect_session`).
async fn stored_ssh_secret(app: &AppHandle, profile_id: Option<&str>) -> Option<String> {
    let profile_id = profile_id?;
    let state = app.try_state::<crate::state::AppState>()?;
    let credentials = state.credentials.clone();
    let store = state.store.clone();
    let lookup = profile_id.to_string();
    match super::blocking(move || {
        vnc_store::resolve_host_credentials(&store, &credentials, &lookup)
    })
    .await
    {
        Ok(Some(stored)) => stored.ssh_passphrase,
        Ok(None) => None,
        Err(e) => {
            tracing::warn!("could not load stored ssh credentials: {e}");
            None
        }
    }
}

/// The drives whose bit is set in a `GetLogicalDrives` mask (bit 0 is `A:`),
/// as folders named `C:` at `C:\`, in drive order.
fn drive_entries(mask: u32) -> Vec<LocalEntry> {
    (0..26u8)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| {
            let letter = char::from(b'A' + bit);
            LocalEntry {
                name: format!("{letter}:"),
                path: format!("{letter}:\\"),
                is_dir: true,
                size: 0,
                modified: None,
                is_symlink: false,
            }
        })
        .collect()
}

/// The drives Windows has now: local disks, removable ones and mapped network
/// drives alike. Read from the drive mask rather than by touching each drive,
/// which could stall on an empty card reader or an unreachable share.
#[cfg(windows)]
fn present_drives() -> u32 {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLogicalDrives() -> u32;
    }
    // SAFETY: takes no arguments and only returns a bit mask.
    unsafe { GetLogicalDrives() }
}

#[cfg(not(windows))]
fn present_drives() -> u32 {
    0
}

fn read_local_dir(dir: &Path) -> Result<Vec<LocalEntry>, String> {
    let read = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut entries = Vec::new();
    for item in read.flatten() {
        let path = item.path();
        let Ok(meta) = item.metadata() else { continue };
        let link = std::fs::symlink_metadata(&path).ok();
        entries.push(LocalEntry {
            name: item.file_name().to_string_lossy().to_string(),
            path: path.to_string_lossy().to_string(),
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64),
            is_symlink: link.map(|m| m.is_symlink()).unwrap_or(false),
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

/// Local mutations must name an absolute path with a real parent, and must
/// never target a filesystem root. Cheap guard against a malformed request
/// turning `remove` into something catastrophic.
fn guard_local_path(path: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err("path must be absolute".into());
    }
    if path.parent().is_none() {
        return Err("refusing to operate on a filesystem root".into());
    }
    if path.file_name().is_none() {
        return Err("path must name a file or directory".into());
    }
    Ok(path)
}

/// The account this app is running as, used when the UI does not know which
/// remote user to log in as.
pub(crate) fn local_username() -> Result<String, String> {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| "no ssh user name was given and none could be guessed".to_string())
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(protocol: &str, credential_id: Option<&str>) -> vnc_store::HostProfile {
        vnc_store::HostProfile {
            protocol: protocol.into(),
            credential_id: credential_id.map(str::to_string),
            ..vnc_store::HostProfile::default()
        }
    }

    /// The file transfer for an SSH host on a saved credential asks whether
    /// that credential is kept in a password manager, so it signs in with the
    /// vault item and not with an account saved before. `linked_vault_item`
    /// decides; a host that names no credential never asks.
    #[test]
    fn a_linked_ssh_host_asks_for_its_vault_item_for_files() {
        assert!(files_may_use_link(&host("ssh", Some("cred-1"))));
        assert!(!files_may_use_link(&host("ssh", None)));
        assert!(!files_may_use_link(&host("ssh", Some(""))));
    }

    /// A VNC or RDP host's item is that protocol's account, never the SSH one
    /// a file transfer needs.
    #[test]
    fn no_other_host_lends_its_vault_item_to_a_file_transfer() {
        assert!(!files_may_use_link(&host("vnc", Some("cred-1"))));
        assert!(!files_may_use_link(&host("rdp", Some("cred-1"))));
        assert!(!files_may_use_link(&host("boundary", Some("cred-1"))));
    }

    #[test]
    fn a_vault_item_gives_the_file_transfer_its_user_and_password() {
        let secret = uuid::Uuid::new_v4().to_string();
        let mut login = vnc_store::VaultLogin::default();
        login.username = Some("ops".into());
        login.password = Some(secret.clone());
        let login = login.into_stored(vnc_store::ProtocolKind::Ssh);
        let (auth, user) = vault_sign_in(login);
        assert_eq!(user.as_deref(), Some("ops"));
        assert!(matches!(auth, vnc_files::SshAuth::Password(p) if p == secret));
    }

    /// No user name in the item means the local user, as everywhere else, and
    /// never the one saved from before the link; no password means the agent.
    #[test]
    fn a_vault_item_without_a_user_or_password_borrows_nothing_saved() {
        let login = vnc_store::StoredCredentials {
            ssh_user: Some("  ".into()),
            ..Default::default()
        };
        let (auth, user) = vault_sign_in(login);
        assert_eq!(user, None);
        assert!(matches!(auth, vnc_files::SshAuth::Agent));
    }

    /// The Files panel, the terminal and Detect use a saved host's SSH secret
    /// only at that host's address. Any port is fine: SSH rides the tunnel
    /// port or 22, never the host's own VNC or RDP port.
    #[test]
    fn a_side_channel_uses_the_saved_secret_only_at_the_saved_address() {
        let host = vnc_store::HostProfile {
            address: "Studio.Example.".to_string(),
            port: 5900,
            ..Default::default()
        };
        assert!(profile_matches_address(&host, "studio.example"));
        assert!(!profile_matches_address(&host, "elsewhere.example"));
        // A host editor whose address field is being changed.
        assert!(!profile_matches_address(&host, "studio2.example"));
        let v6 = vnc_store::HostProfile {
            address: "[2001:db8::7]".to_string(),
            ..Default::default()
        };
        assert!(profile_matches_address(&v6, "2001:db8::7"));
    }

    #[test]
    fn an_agent_sidecar_signs_in_the_way_the_ssh_host_was_saved() {
        let key = r#"{ "v": 1, "auth": "key-file", "keyPath": "C:\\keys\\id_test" }"#;
        assert_eq!(
            sidecar_sign_in(Some(key)),
            (AuthKind::KeyFile, Some(r"C:\keys\id_test".to_string()))
        );
        assert_eq!(
            sidecar_sign_in(Some(r#"{ "v": 1, "auth": "agent" }"#)),
            (AuthKind::Agent, None)
        );
        assert_eq!(
            sidecar_sign_in(Some(r#"{ "v": 1, "auth": "password" }"#)),
            (AuthKind::Stored, None)
        );
    }

    #[test]
    fn an_agent_sidecar_without_ssh_settings_keeps_the_stored_secret() {
        // A VNC host has no SSH settings: the stored secret, then the agent,
        // as before. A key file with no path falls to the agent, which is
        // what the terminal on that host tries next.
        assert_eq!(sidecar_sign_in(None), (AuthKind::Stored, None));
        assert_eq!(
            sidecar_sign_in(Some(r#"{ "v": 1, "auth": "key-file" }"#)),
            (AuthKind::Agent, None)
        );
        assert_eq!(sidecar_sign_in(Some("{not json")), (AuthKind::Stored, None));
    }

    #[test]
    fn connect_outcome_uses_the_ipc_casing() {
        let value = serde_json::to_value(ConnectOutcome::HostKeyPrompt {
            host: "h".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:x".into(),
        })
        .unwrap();
        assert_eq!(value["status"], "host-key-prompt");
        assert_eq!(value["keyType"], "ssh-ed25519");

        let value = serde_json::to_value(ConnectOutcome::Connected {
            host: "h".into(),
            port: 22,
            username: "user".into(),
            home: "/home/user".into(),
        })
        .unwrap();
        assert_eq!(value["status"], "connected");
        assert_eq!(value["home"], "/home/user");
    }

    #[test]
    fn status_is_camel_case() {
        let value = serde_json::to_value(FilesStatus {
            connected: false,
            host: None,
            port: None,
            username: None,
            home: None,
            active_transfers: 0,
            queue_limit: 3,
        })
        .unwrap();
        assert_eq!(value["activeTransfers"], 0);
        assert_eq!(value["queueLimit"], 3);
    }

    #[test]
    fn connect_request_defaults_match_the_contract() {
        let request: FilesConnectRequest =
            serde_json::from_str(r#"{ "host": "h", "username": "user" }"#).unwrap();
        assert_eq!(request.port, 22);
        assert_eq!(request.auth, AuthKind::Stored);
        assert_eq!(request.conflict, vnc_files::ConflictPolicy::Resume);

        let request: FilesConnectRequest = serde_json::from_str(
            r#"{ "host": "h", "port": 2222, "username": "user", "auth": "key-file",
                 "keyPath": "/k", "profileId": "p1", "conflict": "overwrite" }"#,
        )
        .unwrap();
        assert_eq!(request.auth, AuthKind::KeyFile);
        assert_eq!(request.key_path.as_deref(), Some("/k"));
        assert_eq!(request.profile_id.as_deref(), Some("p1"));
        assert!(request.password.is_none());
        assert!(!request.remember);
    }

    /// Issue #135: the login form's password arrives with the request and
    /// never shows up in a log line made from it.
    #[test]
    fn a_typed_password_is_accepted_and_never_printed() {
        let secret = uuid::Uuid::new_v4().to_string();
        let raw = format!(
            r#"{{ "host": "192.0.2.5", "username": "ops", "password": "{secret}", "remember": true }}"#
        );
        let request: FilesConnectRequest = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            request.password.as_ref().map(TypedSecret::expose),
            Some(secret.as_str())
        );
        assert!(request.remember);
        let printed = format!("{request:?}");
        assert!(!printed.contains(&secret), "Debug leaked: {printed}");
    }

    #[test]
    fn login_needed_uses_the_ipc_casing() {
        let value = serde_json::to_value(ConnectOutcome::LoginNeeded {
            host: "192.0.2.5".into(),
            port: 22,
            username: String::new(),
            reason: LoginReason::NoneSaved,
            detail: "no ssh agent is available: the ssh agent holds no identities".into(),
            can_remember: true,
        })
        .unwrap();
        assert_eq!(value["status"], "login-needed");
        assert_eq!(value["reason"], "none-saved");
        assert_eq!(value["canRemember"], true);
        assert_eq!(
            serde_json::to_value(LoginReason::Refused).unwrap(),
            "refused"
        );
    }

    /// Nothing saved means the agent is tried, and its failure asks for a
    /// login rather than reporting the agent; a saved login that is refused
    /// asks too, saying so.
    #[test]
    fn a_refusal_asks_for_a_login_by_where_it_came_from() {
        assert_eq!(LoginSource::Fallback.reason(), LoginReason::NoneSaved);
        assert_eq!(LoginSource::Saved.reason(), LoginReason::Refused);
        assert_eq!(LoginSource::Typed.reason(), LoginReason::Refused);
    }

    /// Only a saved VNC or RDP host has a Files route of its own; an SSH
    /// host's terminal profile already says how to sign in.
    #[test]
    fn only_a_desktop_host_has_a_files_route() {
        let mut vnc = host("vnc", None);
        vnc.address = "192.0.2.40".into();
        vnc.ssh_tunnel = Some(
            r#"{ "enabled": true, "host": "gate.example.com", "files": { "auth": "agent" } }"#
                .into(),
        );
        let route = desktop_files_route(&vnc).unwrap();
        assert_eq!(route.address, "192.0.2.40");
        assert_eq!(route.port, 22);
        assert!(route.via.is_some());

        let mut rdp = host("rdp", None);
        rdp.ssh_tunnel = Some("{not json".into());
        let route = desktop_files_route(&rdp).unwrap();
        assert!(route.via.is_none() && route.login.is_none());

        assert!(desktop_files_route(&host("ssh", None)).is_none());
    }

    #[test]
    fn remembering_a_login_keeps_the_tunnel_and_the_port() {
        let blob = remembered_tunnel_blob(
            Some(
                r#"{"enabled":true,"host":"gate.example.com","port":2222,"user":"jump","auth":"agent",
                "files":{"port":2022,"auth":"agent","credentialId":"c1"}}"#,
            ),
            None,
        );
        let tunnel = crate::tunnel::SshTunnelSettings::parse(&blob)
            .unwrap()
            .unwrap();
        assert!(tunnel.enabled);
        assert_eq!(tunnel.host, "gate.example.com");
        assert_eq!(tunnel.port, 2222);
        assert_eq!(tunnel.auth, AuthKind::Agent);
        assert_eq!(
            tunnel.files_login(),
            Some(crate::tunnel::FilesLogin {
                port: Some(2022),
                auth: FilesAuth::Password,
                key_path: None,
                credential_id: None,
            })
        );

        // A host with no tunnel settings gets a login and no tunnel.
        let blob = remembered_tunnel_blob(None, None);
        let tunnel = crate::tunnel::SshTunnelSettings::parse(&blob)
            .unwrap()
            .unwrap();
        assert!(!tunnel.enabled);
        assert_eq!(
            tunnel.files_login().map(|l| (l.port, l.auth)),
            Some((None, FilesAuth::Password))
        );
        assert_eq!(remembered_tunnel_blob(Some("[1,2]"), None), blob);
    }

    /// A store and an unlocked encrypted file in a throwaway directory.
    fn stores() -> (
        tempfile::TempDir,
        vnc_store::Store,
        vnc_store::CredentialStore,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store = vnc_store::Store::open(Some(dir.path().to_path_buf())).unwrap();
        let creds = vnc_store::CredentialStore::new_with_file_backend(dir.path().to_path_buf());
        creds.unlock(&uuid::Uuid::new_v4().to_string()).unwrap();
        (dir, store, creds)
    }

    /// A VNC host behind a tunnel, whose Files login is a password on 2022.
    fn tunnelled_vnc_host(store: &vnc_store::Store) -> vnc_store::HostProfile {
        let mut h = host("vnc", None);
        h.friendly_name = "Box".into();
        h.address = "192.0.2.41".into();
        h.ssh_tunnel = Some(
            r#"{"enabled":true,"host":"gate.example.com","port":2222,"user":"jump","auth":"agent",
                "files":{"port":2022,"auth":"password"}}"#
                .into(),
        );
        store.save_host(&h).unwrap();
        h
    }

    fn files_login_of(store: &vnc_store::Store, id: &str) -> crate::tunnel::FilesLogin {
        let host = store.get_host(id).unwrap().unwrap();
        crate::tunnel::SshTunnelSettings::parse(host.ssh_tunnel.as_deref().unwrap())
            .unwrap()
            .unwrap()
            .files_login()
            .unwrap()
    }

    /// Issue #135: "Save as a saved credential" in the Files panel makes a
    /// named password credential from the typed login, and the host's Files
    /// login names it, keeping its port and the tunnel.
    #[test]
    fn a_typed_login_saved_by_name_becomes_a_saved_credential() {
        let (_dir, store, creds) = stores();
        let h = tunnelled_vnc_host(&store);
        let password = uuid::Uuid::new_v4().to_string();
        let made = save_login_as_credential(
            &store,
            &creds,
            &h.id,
            " ops@192.0.2.41 ",
            Some("ops".into()),
            &password,
        )
        .unwrap();
        assert_eq!(made.name, "ops@192.0.2.41");
        assert_eq!(made.kind, "password");
        assert_eq!(made.username.as_deref(), Some("ops"));
        assert!(made.has_secret);
        assert!(made.vault.is_none());
        assert_eq!(store.list_credentials().unwrap().len(), 1);

        // The password is the credential's, read back the way a connect does.
        let login = vnc_store::credential_ssh_login(&store, &creds, &made.id)
            .unwrap()
            .unwrap();
        assert_eq!(login.user.as_deref(), Some("ops"));
        assert_eq!(login.secret.as_deref(), Some(password.as_str()));
        assert!(login.key_path.is_none());

        // Nothing is written under the host's own id.
        assert!(creds.load(&h.id).unwrap().is_none());

        assert_eq!(
            files_login_of(&store, &h.id),
            crate::tunnel::FilesLogin {
                port: Some(2022),
                auth: FilesAuth::Password,
                key_path: None,
                credential_id: Some(made.id.clone()),
            }
        );
        let host = store.get_host(&h.id).unwrap().unwrap();
        let tunnel = crate::tunnel::SshTunnelSettings::parse(host.ssh_tunnel.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert!(tunnel.enabled);
        assert_eq!(tunnel.host, "gate.example.com");
        assert_eq!(tunnel.port, 2222);
    }

    /// While the encrypted file is locked the credential row is still saved
    /// and the host still linked; the password waits for the unlock.
    #[test]
    fn a_login_saved_by_name_while_locked_still_links_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let store = vnc_store::Store::open(Some(dir.path().to_path_buf())).unwrap();
        let creds = vnc_store::CredentialStore::new_with_file_backend(dir.path().to_path_buf());
        assert!(creds.is_locked());
        let h = tunnelled_vnc_host(&store);
        let made = save_login_as_credential(
            &store,
            &creds,
            &h.id,
            "ops@192.0.2.41",
            None,
            &uuid::Uuid::new_v4().to_string(),
        )
        .unwrap();
        assert_eq!(store.list_credentials().unwrap().len(), 1);
        assert_eq!(files_login_of(&store, &h.id).credential_id, Some(made.id));
    }

    #[test]
    fn a_remember_name_is_optional_in_the_request() {
        let request: FilesConnectRequest = serde_json::from_str(
            r#"{ "host": "192.0.2.5", "username": "ops", "remember": true, "rememberName": "ops@192.0.2.5" }"#,
        )
        .unwrap();
        assert_eq!(request.remember_name.as_deref(), Some("ops@192.0.2.5"));
        let request: FilesConnectRequest =
            serde_json::from_str(r#"{ "host": "192.0.2.5", "username": "ops" }"#).unwrap();
        assert!(request.remember_name.is_none());
    }

    #[test]
    fn an_unreachable_sftp_server_is_said_plainly() {
        let refused = FilesError::Connect {
            host: "192.0.2.50".into(),
            port: 22,
            reason: "Connection refused".into(),
        };
        let direct = describe_connect_failure(&refused, "192.0.2.50", 22, None);
        assert!(direct.starts_with(
            "Could not reach SSH on 192.0.2.50:22 for file transfer (Connection refused)."
        ));
        assert!(!direct.contains("agent"));
        let via = describe_connect_failure(
            &FilesError::Timeout,
            "192.0.2.50",
            22,
            Some("gate.example.com"),
        );
        assert!(via.starts_with(
            "The SSH tunnel's server gate.example.com could not reach SSH on 192.0.2.50:22"
        ));
        // Anything else is the sidecar's own sentence.
        let other = FilesError::Sftp("permission denied".into());
        assert_eq!(
            describe_connect_failure(&other, "h", 22, None),
            other.to_string()
        );
    }

    #[test]
    fn local_mutations_refuse_roots_and_relative_paths() {
        assert!(guard_local_path("relative/path").is_err());
        assert!(guard_local_path("/").is_err());
        #[cfg(unix)]
        assert!(guard_local_path("/tmp/thing").is_ok());
    }

    /// On Windows a path is absolute only with a drive or a UNC share.
    /// "\tmp\thing" and "C:thing" depend on the current drive or its current
    /// directory, so a remove or rename must refuse them.
    #[cfg(windows)]
    #[test]
    fn windows_local_mutations_need_a_drive_or_share() {
        assert!(guard_local_path(r"C:\tmp\thing").is_ok());
        assert!(guard_local_path(r"\\server\share\thing").is_ok());
        assert!(guard_local_path(r"\tmp\thing").is_err());
        assert!(guard_local_path("/tmp/thing").is_err());
        assert!(guard_local_path("C:thing").is_err());
        assert!(guard_local_path(r"C:\").is_err());
        assert!(guard_local_path(r"\\server\share\").is_err());
    }

    #[test]
    fn a_missing_pin_file_yields_an_empty_store() {
        let dir = tempfile::tempdir().unwrap();
        let state = FilesState::new(dir.path().to_path_buf());
        assert!(state.host_keys.lock().pins.is_empty());

        state
            .host_keys
            .lock()
            .trust("h", 22, "ssh-ed25519", "SHA256:x", 1);
        state.persist_pins();

        let reloaded = FilesState::new(dir.path().to_path_buf());
        assert_eq!(reloaded.host_keys.lock().pins.len(), 1);
        assert_eq!(reloaded.host_keys.lock().pins[0].fingerprint, "SHA256:x");
    }

    /// A pin file written before host keys were keyed on the canonical host
    /// can name one machine twice; loading it must leave a single pin.
    #[test]
    fn loading_merges_duplicate_spellings_of_one_host() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(PIN_FILE),
            r#"{ "pins": [
                   { "host": "studio.local", "port": 22, "keyType": "ssh-ed25519",
                     "fingerprint": "SHA256:old", "firstTrustedAt": 1, "lastSeenAt": 1 },
                   { "host": "studio.local.", "port": 22, "keyType": "ssh-ed25519",
                     "fingerprint": "SHA256:new", "firstTrustedAt": 2, "lastSeenAt": 9 }
                 ] }"#,
        )
        .unwrap();
        let state = FilesState::new(dir.path().to_path_buf());
        let pins = state.host_keys.lock();
        assert_eq!(pins.pins.len(), 1);
        assert_eq!(pins.pins[0].fingerprint, "SHA256:new");
    }

    #[test]
    fn a_corrupt_pin_file_does_not_break_startup() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PIN_FILE), b"{not json").unwrap();
        let state = FilesState::new(dir.path().to_path_buf());
        assert!(state.host_keys.lock().pins.is_empty());
    }

    /// Issue #154: the session terminal of a VNC host with a saved SSH login
    /// for file transfer signs in with that login on its saved port, exactly
    /// like the Files panel, and not with the agent. Another port, or no
    /// saved host, keeps nothing saved for the host.
    #[test]
    fn a_desktop_hosts_files_login_signs_in_its_terminal_on_its_own_port() {
        let mut vnc = host("vnc", None);
        vnc.id = "host-1".into();
        vnc.address = "192.0.2.41".into();
        vnc.ssh_tunnel = Some(
            r#"{ "files": { "port": 2222, "auth": "password", "credentialId": "c1" } }"#.into(),
        );

        let (saved, route) = desktop_login_route(Some(vnc.clone()), 2222);
        assert_eq!(saved.map(|p| p.id).as_deref(), Some("host-1"));
        let route = route.expect("a VNC host has a Files route");
        assert_eq!(route.port, 2222);
        assert!(route.via.is_none());
        let login = route.login.expect("the saved Files login is used");
        assert_eq!(login.auth, FilesAuth::Password);
        assert_eq!(login.credential_id.as_deref(), Some("c1"));

        let (saved, route) = desktop_login_route(Some(vnc), 22);
        assert!(saved.is_none() && route.is_none());

        let (saved, route) = desktop_login_route(None, 2222);
        assert!(saved.is_none() && route.is_none());

        // A saved SSH host keeps its own terminal sign in: no Files route.
        let (saved, route) = desktop_login_route(Some(host("ssh", None)), 22);
        assert!(saved.is_some() && route.is_none());
    }

    #[test]
    fn a_terminal_without_a_saved_password_says_how_to_add_one() {
        assert!(TERMINAL_NEEDS_PASSWORD.contains("no password"));
        assert!(!TERMINAL_NEEDS_PASSWORD.contains("agent"));
    }

    /// Issue #153: a Windows machine's root lists its drives, as folders the
    /// pane opens at the drive's root.
    #[test]
    fn the_local_root_lists_the_drives_windows_has() {
        // A:, C:, D: and Z:
        let mask = 1 | (1 << 2) | (1 << 3) | (1 << 25);
        let drives = drive_entries(mask);
        let names: Vec<_> = drives.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["A:", "C:", "D:", "Z:"]);
        assert_eq!(drives[1].path, "C:\\");
        assert!(drives
            .iter()
            .all(|d| d.is_dir && !d.is_symlink && d.size == 0));
        assert!(drive_entries(0).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn this_windows_machine_has_its_system_drive() {
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let drives = drive_entries(present_drives());
        assert!(
            drives.iter().any(|d| d.name.eq_ignore_ascii_case(&system)),
            "{system} missing from {:?}",
            drives.iter().map(|d| &d.name).collect::<Vec<_>>()
        );
    }
}
