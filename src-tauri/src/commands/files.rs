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
    SshConfig, TransferEvent, TransferQueue, MAX_CONCURRENT_TRANSFERS,
};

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

    // The saved host is only used at its own address (see `profile_for_address`),
    // for its vault item and for the secret DeskVNC keeps alike.
    let profile_id = profile_for_address(&app, config.profile_id.as_deref(), &config.host).await;
    // A saved SSH host whose saved credential is kept in a password manager
    // signs in with that item here too, as its terminal does, by the same rule
    // (`vnc_store::linked_vault_item`). Only for the panel's "stored" sign in:
    // a key file or an agent the person chose is theirs.
    let linked = if config.auth == AuthKind::Stored {
        vault_ssh_login(
            &app,
            &super::providers::Asker::Person {
                window_label: window.label().to_string(),
            },
            profile_id.as_deref(),
            &config.host,
            config.port,
        )
        .await?
    } else {
        None
    };
    let (auth, vault_user) = match linked {
        Some(login) => vault_sign_in(login),
        None => (
            build_auth(
                &app,
                config.auth,
                config.key_path.as_deref(),
                profile_id.as_deref(),
            )
            .await?,
            None,
        ),
    };
    // An empty username means "same user as here", the overwhelmingly common
    // case for a personal machine, and better than making the user retype it.
    // A vault item's user name comes before that, as it does in the terminal.
    let username = if config.username.trim().is_empty() {
        match vault_user {
            Some(user) => user,
            None => local_username()?,
        }
    } else {
        config.username.clone()
    };
    let cfg = FileTransferConfig {
        ssh: SshConfig {
            host: config.host.clone(),
            port: config.port,
            username,
            auth,
            connect_timeout_ms: 15_000,
        },
        default_remote_dir: config.default_remote_dir.clone(),
        conflict: config.conflict,
    };

    let pins = state.host_keys.clone();
    let session = match SftpSession::connect(cfg.clone(), pins.clone()).await {
        Ok(session) => session,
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
                SftpSession::connect(cfg, pins.clone())
                    .await
                    .map_err(|e| e.to_string())?
            } else {
                return Ok(ConnectOutcome::HostKeyPrompt {
                    host,
                    port,
                    key_type,
                    fingerprint,
                });
            }
        }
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
        Err(e) => return Err(e.to_string()),
    };

    // A successful connect means the pin verified; refresh last-seen.
    pins.lock().touch(&config.host, config.port, now_secs());
    state.persist_pins();

    let home = session.home_dir().await.unwrap_or_else(|_| ".".to_string());
    let entry = Arc::new(FilesEntry {
        sftp: Arc::new(session),
        queue: Arc::new(TransferQueue::new(MAX_CONCURRENT_TRANSFERS)),
        window_label: window.label().to_string(),
        home: home.clone(),
    });
    state
        .sessions
        .lock()
        .insert(session_id.clone(), entry.clone());

    tracing::info!(session = %session_id, endpoint = %format!("{}:{}", config.host, config.port), "sftp sidecar ready");
    Ok(ConnectOutcome::Connected {
        host: entry.sftp.host().to_string(),
        port: entry.sftp.port(),
        username: entry.sftp.username().to_string(),
        home,
    })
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

/// `profile_id` when that saved host lives at `host`, and nothing otherwise.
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
pub(crate) async fn profile_for_address(
    app: &AppHandle,
    profile_id: Option<&str>,
    host: &str,
) -> Option<String> {
    let profile_id = profile_id?;
    let state = app.try_state::<crate::state::AppState>()?;
    let store = state.store.clone();
    let lookup = profile_id.to_string();
    let saved = super::blocking(move || store.get_host(&lookup))
        .await
        .ok()??;
    if profile_matches_address(&saved, host) {
        Some(saved.id)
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
}
