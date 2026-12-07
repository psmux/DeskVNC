//! Password manager commands.
//!
//! A saved credential can keep its user name and password in a password
//! manager (Bitwarden today) instead of in DeskVNC. The credential only says
//! which vault item it is. The design and the threat model are in
//! `docs/CREDENTIAL_PROVIDERS.md`.
//!
//! Opt in. The registry starts empty and reads which providers this person
//! added from a record in the credential store, never from SQLite. With none
//! added every command here answers from memory, lists nothing and starts no
//! process, and no timer runs.
//!
//! SECURITY INVARIANTS:
//!
//! * The webview never receives a password. The login is fetched in Rust by
//!   [`linked_credentials`], inside `connect_session`, `files_connect` and the
//!   agent sidecar, and goes straight into the connect options.
//! * Which window may call what is checked here as well as in the capability
//!   files, because a capability file can be misconfigured: the add, remove,
//!   lock, search and binding commands answer the main window only, and the
//!   unlock pair answers only the `provider-unlock-<id>` window of that very
//!   provider.
//! * Adding and removing a provider, and approving an item for a host its own
//!   URIs do not name, each need a yes in a native dialog Rust shows. There is
//!   no command that approves a binding; an agent never sees a dialog.
//! * Every failure on the connect path fails the connect. Nothing falls back
//!   to a password DeskVNC keeps or to a prompt.
//!
//! Every provider call may run a child process, so everything hops to a
//! blocking thread.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use vnc_store::{
    CredentialStore, Dialed, HostProfile, ProtocolKind, ProviderConfig, ProviderRegistry,
    ProviderState, Resolution, StoredCredentials, UnlockFieldKind, UnlockInput, UnlockPrompt,
    VaultItem, VaultNear, VaultRef, Via, Who,
};

/// The registry, as Tauri managed state, and what the shell keeps beside it.
pub struct Providers {
    pub registry: Arc<ProviderRegistry>,
    /// Machines an agent asked to open, for a short while: a connect for one
    /// of them never shows a person a dialog on the agent's behalf.
    agent_dials: Mutex<Vec<AgentDial>>,
    /// Whether the auto lock timer runs. It starts the first time a provider
    /// is enabled, so an install with none never runs it.
    ticking: AtomicBool,
}

impl Providers {
    pub fn new() -> Self {
        Self::with_registry(ProviderRegistry::new())
    }

    pub fn with_registry(registry: ProviderRegistry) -> Self {
        Self {
            registry: Arc::new(registry),
            agent_dials: Mutex::new(Vec::new()),
            ticking: AtomicBool::new(false),
        }
    }

    /// Note that an agent is about to open this machine. The first connect
    /// for it in the next [`AGENT_DIAL_WINDOW`] is treated as the agent's
    /// own. Call it only when a dial will actually follow, not for a machine
    /// that is already open.
    pub fn note_agent_dial(&self, host_id: Option<&str>, address: &str, port: u16) {
        let now = Instant::now();
        let mut dials = self.agent_dials.lock();
        dials.retain(|d| now.duration_since(d.at) < AGENT_DIAL_WINDOW);
        dials.push(AgentDial {
            host_id: host_id
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_string),
            address: vnc_store::normalize_address(address),
            port,
            at: now,
        });
    }

    /// Whether an agent asked to open this machine a moment ago. The mark is
    /// used up by the first connect that finds it, so a person's own connect
    /// later in the window is a person's again.
    pub fn take_agent_dial(&self, profile_id: Option<&str>, address: &str, port: u16) -> bool {
        let now = Instant::now();
        let address = vnc_store::normalize_address(address);
        let profile_id = profile_id.map(str::trim).filter(|p| !p.is_empty());
        let mut dials = self.agent_dials.lock();
        dials.retain(|d| now.duration_since(d.at) < AGENT_DIAL_WINDOW);
        let found = dials.iter().position(|d| {
            (d.host_id.is_some() && d.host_id.as_deref() == profile_id)
                || (d.address == address && d.port == port)
        });
        found.map(|at| dials.remove(at)).is_some()
    }
}

impl Default for Providers {
    fn default() -> Self {
        Self::new()
    }
}

struct AgentDial {
    host_id: Option<String>,
    address: String,
    port: u16,
    at: Instant,
}

/// How long an agent's open marks its machine as dialled by an agent. Longer
/// than the opener waits for a window to claim the session; a person who opens
/// the same machine inside it only loses the unlock window and the approval
/// dialog for that one attempt, never gains a sign in.
pub const AGENT_DIAL_WINDOW: Duration = Duration::from_secs(60);

/// The event every window hears when a provider was unlocked, locked (by
/// hand or by the idle timer), added or removed. Payload:
/// `{ "provider": "bitwarden" }`.
pub const SECRET_PROVIDERS_CHANGED: &str = "secret-providers-changed";

fn announce_change(app: &AppHandle, provider: &str) {
    let _ = app.emit(
        SECRET_PROVIDERS_CHANGED,
        serde_json::json!({ "provider": provider }),
    );
}

// ---- error symbols ---------------------------------------------------------

/// A connect needed a provider that is locked. The person unlocks it and
/// connects again.
pub const PROVIDER_LOCKED: &str = "provider-locked";
/// The item's URIs do not name the dialed host and the person said no, or
/// could not be asked (an agent's connect).
pub const PROVIDER_BINDING_REFUSED: &str = "provider-binding-refused";
/// The credential names a provider that is not added (any more).
pub const PROVIDER_REMOVED: &str = "provider-removed";
/// The person said no to the native add confirmation.
pub const PROVIDER_ADD_CANCELLED: &str = "provider-add-cancelled";
/// The person said no to the native remove confirmation.
pub const PROVIDER_REMOVE_CANCELLED: &str = "provider-remove-cancelled";
/// Any other failure on the connect path: the store, the provider's program,
/// an item that is gone.
pub const LINK_ERROR: &str = "password-manager-link";

fn symbol(symbol: &str, message: impl std::fmt::Display) -> String {
    format!("{symbol}: {message}")
}

/// A connect error that names the provider: `provider-locked:bitwarden
/// Bitwarden is locked; ...`. The webview reads the id after the colon, up to
/// the first space, so "Unlock and retry" can ask for that provider's unlock
/// window. The id comes from a stored row, so anything but `a-z`, `0-9` and
/// `-` is dropped, and an empty one reads `unknown`.
fn provider_symbol(symbol: &str, provider: &str, message: impl std::fmt::Display) -> String {
    let id: String = provider
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .take(32)
        .collect();
    let id = if id.is_empty() { "unknown" } else { &id };
    format!("{symbol}:{id} {message}")
}

/// The symbol a connect for an item of `provider` fails with for `e`.
fn connect_error(provider: &str, e: &vnc_store::Error) -> String {
    use vnc_store::Error;
    match e {
        Error::ProviderLocked { .. } => provider_symbol(PROVIDER_LOCKED, provider, e),
        Error::ProviderNotEnabled { .. } | Error::UnknownProvider(_) => {
            provider_symbol(PROVIDER_REMOVED, provider, e)
        }
        _ => symbol(LINK_ERROR, e),
    }
}

/// What a Preferences command rejects with: the provider's sentence, with the
/// removed symbol in front when the provider is not added.
fn command_error(e: vnc_store::Error) -> String {
    match e {
        vnc_store::Error::ProviderNotEnabled { .. } | vnc_store::Error::UnknownProvider(_) => {
            symbol(PROVIDER_REMOVED, e)
        }
        other => other.to_string(),
    }
}

/// Refuses a change to the added password managers while the credential
/// store is locked, before any native question is asked.
///
/// The record of added password managers is kept in the credential store.
/// On a computer with no usable keychain that is the encrypted file, and
/// while it is locked nothing can be written to it. The refusal is the
/// store's own locked message, which the webview knows: it asks for the
/// master password and sends the change once more after the unlock. Checked
/// before the confirmation so the person is not asked to confirm twice.
async fn refuse_while_store_locked(creds: Arc<CredentialStore>) -> Result<(), String> {
    let locked = tokio::task::spawn_blocking(move || creds.is_locked())
        .await
        .map_err(|e| e.to_string())?;
    if locked {
        return Err(vnc_store::Error::Locked.to_string());
    }
    Ok(())
}

/// What a connect fails with when a yes to "Use it" could not be kept. While
/// the credential store is locked that is said plainly, so the person knows
/// to unlock it; nothing was sent either way.
fn approval_not_kept(provider: &str, e: &vnc_store::Error) -> String {
    match e {
        vnc_store::Error::Locked => symbol(LINK_ERROR, APPROVAL_STORE_LOCKED),
        other => connect_error(provider, other),
    }
}

/// The sentence for an approval that cannot be kept while the encrypted
/// password file is locked. The webview shows it with ", then reconnect."
const APPROVAL_STORE_LOCKED: &str =
    "the approval cannot be kept while the password file is locked; unlock it with your master password";

async fn run<T, F>(f: F) -> Result<T, String>
where
    F: FnOnce() -> vnc_store::Result<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
        .map_err(command_error)
}

// ---- window rules ----------------------------------------------------------

/// The label of the unlock window for `provider`.
pub fn unlock_window_label(provider: &str) -> String {
    format!("provider-unlock-{provider}")
}

/// Refuse a caller that is not the main window.
fn require_main(label: &str) -> Result<(), String> {
    if label == crate::windows::MAIN_WINDOW_LABEL {
        Ok(())
    } else {
        Err(format!(
            "password managers are managed from the main window, not {label}"
        ))
    }
}

/// Refuse a caller that is not the unlock window of exactly `provider`.
fn require_unlock_window(label: &str, provider: &str) -> Result<(), String> {
    if vnc_store::catalog_entry(provider).is_some() && label == unlock_window_label(provider) {
        Ok(())
    } else {
        Err(format!("{label} may not unlock {provider}"))
    }
}

/// The windows that may ask for an unlock window: the library and session
/// windows.
fn may_request_unlock(label: &str) -> bool {
    label == crate::windows::MAIN_WINDOW_LABEL || label.starts_with("session-")
}

// ---- DTOs ------------------------------------------------------------------

/// One catalog entry, for the add dialog.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItem {
    pub id: String,
    pub name: String,
}

/// One added provider, for Preferences and the editor's picker.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub state: &'static str,
    pub account: Option<String>,
    pub detail: Option<String>,
    pub idle_lock_minutes: u32,
    /// The program it runs, as it was added. Not a secret: Preferences shows
    /// it so the person can change it, and the shell asks again natively.
    pub program: String,
}

fn state_name(state: ProviderState) -> &'static str {
    match state {
        ProviderState::Ready => "ready",
        ProviderState::Locked => "locked",
        ProviderState::SignedOut => "signedOut",
        ProviderState::NotInstalled => "notInstalled",
        ProviderState::Error => "error",
    }
}

/// What the unlock window shows: the provider's name and how it asks.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UnlockPromptInfo {
    pub name: String,
    #[serde(flatten)]
    pub prompt: PromptInfo,
}

/// How the unlock window asks.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PromptInfo {
    Delegated,
    Fields { fields: Vec<FieldInfo> },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldInfo {
    pub id: String,
    pub label: String,
    pub kind: &'static str,
}

impl From<UnlockPrompt> for PromptInfo {
    fn from(prompt: UnlockPrompt) -> Self {
        match prompt {
            UnlockPrompt::Delegated => PromptInfo::Delegated,
            UnlockPrompt::Fields(fields) => PromptInfo::Fields {
                fields: fields
                    .into_iter()
                    .map(|f| FieldInfo {
                        id: f.id,
                        label: f.label,
                        kind: match f.kind {
                            UnlockFieldKind::Secret => "secret",
                            UnlockFieldKind::Text => "text",
                            UnlockFieldKind::FilePath => "filePath",
                        },
                    })
                    .collect(),
            },
        }
    }
}

/// One approval, as Preferences lists it. `itemName` is the name a saved
/// credential recorded when the item was picked, when one names it; nothing
/// is read from the vault to list these.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingInfo {
    pub provider: String,
    pub item_id: String,
    pub item_name: Option<String>,
    pub address: String,
    pub port: u16,
    /// The gateway the approval was given through, or `null` for a direct
    /// connect.
    pub via: Option<Via>,
}

// ---- startup, unlock of the store, timer, exit -----------------------------

/// Read the added providers from the protected record. Called at startup and
/// again after the credential store unlocks. Starts the auto lock timer when
/// something is added, and tells every window.
pub fn load(app: &AppHandle) {
    let (Some(providers), Some(state)) = (
        app.try_state::<Providers>(),
        app.try_state::<crate::state::AppState>(),
    ) else {
        return;
    };
    let registry = providers.registry.clone();
    let creds = state.credentials.clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let loaded = tokio::task::spawn_blocking(move || {
            let outcome = registry.load(&creds);
            (outcome, registry.enabled())
        })
        .await;
        let Ok((outcome, enabled)) = loaded else {
            return;
        };
        if let Err(e) = outcome {
            tracing::warn!("the added password managers could not be read: {e}");
        }
        if !enabled.is_empty() {
            ensure_ticker(&app);
            for provider in enabled {
                announce_change(&app, &provider.id);
            }
        }
    });
}

/// Start the auto lock timer once. Every [`vnc_store::TICK_INTERVAL`] it
/// locks what has been idle too long, or everything after a sleep or a clock
/// change, and announces what it locked.
fn ensure_ticker(app: &AppHandle) {
    let Some(providers) = app.try_state::<Providers>() else {
        return;
    };
    if providers.ticking.swap(true, Ordering::SeqCst) {
        return;
    }
    let registry = providers.registry.clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(vnc_store::TICK_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            let registry = registry.clone();
            let locked = tokio::task::spawn_blocking(move || registry.tick(SystemTime::now()))
                .await
                .unwrap_or_default();
            for id in locked {
                announce_change(&app, &id);
            }
        }
    });
}

/// Lock every provider. On exit.
pub fn lock_all(app: &AppHandle) {
    if let Some(providers) = app.try_state::<Providers>() {
        providers.registry.lock_all();
    }
}

// ---- Preferences -----------------------------------------------------------

/// Every provider this build ships. Static; starts nothing.
#[tauri::command]
pub fn secret_provider_catalog(window: WebviewWindow) -> Result<Vec<CatalogItem>, String> {
    require_main(window.label())?;
    Ok(catalog_items())
}

fn catalog_items() -> Vec<CatalogItem> {
    vnc_store::catalog()
        .iter()
        .map(|e| CatalogItem {
            id: e.id.to_string(),
            name: e.name.to_string(),
        })
        .collect()
}

/// The added providers and their state. With none added this is `[]` and no
/// process starts.
#[tauri::command]
pub async fn secret_providers(
    window: WebviewWindow,
    providers: State<'_, Providers>,
) -> Result<Vec<ProviderInfo>, String> {
    require_main(window.label())?;
    let registry = providers.registry.clone();
    tokio::task::spawn_blocking(move || list_enabled(&registry))
        .await
        .map_err(|e| e.to_string())
}

/// The body of [`secret_providers`]: `status` only for added providers.
fn list_enabled(registry: &ProviderRegistry) -> Vec<ProviderInfo> {
    registry
        .enabled()
        .into_iter()
        .filter_map(|p| {
            let status = registry.status(&p.id).ok()?;
            Some(ProviderInfo {
                id: p.id,
                name: p.name,
                state: state_name(status.state),
                account: status.account,
                detail: status.detail,
                idle_lock_minutes: p.idle_lock_minutes,
                program: p.program.display().to_string(),
            })
        })
        .collect()
}

/// Where the provider's program usually is, as a suggestion for the add
/// dialog. Looks at files only.
#[tauri::command]
pub async fn detect_secret_provider_program(
    window: WebviewWindow,
    providers: State<'_, Providers>,
    provider: String,
) -> Result<Option<String>, String> {
    require_main(window.label())?;
    let registry = providers.registry.clone();
    let found = run(move || registry.detect_program(&provider)).await?;
    Ok(found.map(|p| p.display().to_string()))
}

/// Add a provider, or change the program or idle time of one already added,
/// after a yes in a native dialog that names the program.
#[tauri::command]
pub async fn add_secret_provider(
    app: AppHandle,
    window: WebviewWindow,
    providers: State<'_, Providers>,
    state: State<'_, crate::state::AppState>,
    provider: String,
    program: String,
    idle_lock_minutes: u32,
) -> Result<(), String> {
    require_main(window.label())?;
    let entry = vnc_store::catalog_entry(&provider)
        .ok_or_else(|| format!("this version knows no password manager called {provider:?}"))?;
    if program.chars().any(char::is_control) {
        return Err("the program path has a line break or a control character in it".into());
    }
    let path = PathBuf::from(program.trim());
    check_program(&path)?;
    let idle_lock_minutes = idle_lock_minutes.clamp(1, vnc_store::MAX_IDLE_LOCK_MINUTES);
    let existing = providers
        .registry
        .enabled()
        .into_iter()
        .find(|p| p.id == entry.id);
    refuse_while_store_locked(state.credentials.clone()).await?;
    let ask = add_question(entry.name, existing.as_ref(), &path, idle_lock_minutes);
    if !confirm(
        &app,
        Some(&window),
        &ask.title,
        &ask.message,
        &ask.yes,
        "Cancel",
    )
    .await
    {
        return Err(symbol(
            PROVIDER_ADD_CANCELLED,
            if existing.is_some() {
                "nothing was changed"
            } else {
                "nothing was added"
            },
        ));
    }
    let registry = providers.registry.clone();
    let creds = state.credentials.clone();
    let config = ProviderConfig {
        id: entry.id.to_string(),
        program: path,
        idle_lock_minutes,
    };
    run(move || registry.add(config, &creds)).await?;
    ensure_ticker(&app);
    announce_change(&app, entry.id);
    Ok(())
}

/// The native question `add_secret_provider` asks.
struct AddQuestion {
    title: String,
    message: String,
    yes: String,
}

/// "Add" for a provider that is not added yet; "Change" for one that is,
/// with the old and new program and idle time wherever they differ, so a
/// webview cannot quietly change either behind a dialog that says "Add".
fn add_question(
    name: &str,
    existing: Option<&vnc_store::EnabledProvider>,
    path: &std::path::Path,
    minutes: u32,
) -> AddQuestion {
    let minutes_text = |m: u32| {
        if m == 1 {
            "1 minute".to_string()
        } else {
            format!("{m} minutes")
        }
    };
    match existing {
        None => AddQuestion {
            title: format!("Add {name}"),
            message: format!(
                "Add {name} as a password manager?\n\nDeskVNC will run this program to read the logins you choose:\n\n{path}\n\nIt locks after {minutes} unused.\n\nOnly add a program you trust.",
                path = path.display(),
                minutes = minutes_text(minutes),
            ),
            yes: "Add".into(),
        },
        Some(old) => {
            let program = if old.program == path {
                format!(
                    "Program (unchanged):\n\n{}",
                    path.display()
                )
            } else {
                format!(
                    "Program now:\n\n{}\n\nProgram after the change:\n\n{}",
                    old.program.display(),
                    path.display()
                )
            };
            let idle = if old.idle_lock_minutes == minutes {
                format!("Locks after {} unused (unchanged).", minutes_text(minutes))
            } else {
                format!(
                    "Locks after {} unused now, {} after the change.",
                    minutes_text(old.idle_lock_minutes),
                    minutes_text(minutes)
                )
            };
            AddQuestion {
                title: format!("Change {name}"),
                message: format!(
                    "Change how {name} is set up? It will be locked.\n\n{program}\n\n{idle}\n\nOnly use a program you trust."
                ),
                yes: "Change".into(),
            }
        }
    }
}

/// What `add_secret_provider` asks of a program before it asks the person.
fn check_program(path: &std::path::Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("the program must be given as a full path".into());
    }
    if !path.is_file() {
        return Err(format!("there is no program at {}", path.display()));
    }
    Ok(())
}

/// Remove a provider, after a yes in a native dialog that says how many saved
/// credentials use it. Those keep naming its items and fail with
/// `provider-removed` until they are pointed somewhere else.
#[tauri::command]
pub async fn remove_secret_provider(
    app: AppHandle,
    window: WebviewWindow,
    providers: State<'_, Providers>,
    state: State<'_, crate::state::AppState>,
    provider: String,
) -> Result<(), String> {
    require_main(window.label())?;
    let entry = vnc_store::catalog_entry(&provider)
        .ok_or_else(|| format!("this version knows no password manager called {provider:?}"))?;
    refuse_while_store_locked(state.credentials.clone()).await?;
    let store = state.store.clone();
    let id = entry.id;
    let using = super::blocking(move || {
        store.list_credentials().map(|all| {
            all.iter()
                .filter(|c| c.vault.as_ref().is_some_and(|v| v.provider == id))
                .count()
        })
    })
    .await?;
    let message = match using {
        0 => format!("Remove {}? No saved credential uses it.", entry.name),
        1 => format!(
            "Remove {}? One saved credential uses it. It will fail to connect until you choose another place for its password.",
            entry.name
        ),
        n => format!(
            "Remove {}? {n} saved credentials use it. They will fail to connect until you choose another place for their passwords.",
            entry.name
        ),
    };
    if !confirm(
        &app,
        Some(&window),
        &format!("Remove {}", entry.name),
        &message,
        "Remove",
        "Cancel",
    )
    .await
    {
        return Err(symbol(PROVIDER_REMOVE_CANCELLED, "nothing was removed"));
    }
    let registry = providers.registry.clone();
    let creds = state.credentials.clone();
    run(move || registry.remove(id, &creds)).await?;
    announce_change(&app, id);
    Ok(())
}

#[tauri::command]
pub async fn lock_secret_provider(
    app: AppHandle,
    window: WebviewWindow,
    providers: State<'_, Providers>,
    provider: String,
) -> Result<(), String> {
    require_main(window.label())?;
    let registry = providers.registry.clone();
    let id = provider.clone();
    run(move || registry.lock(&id)).await?;
    announce_change(&app, &provider);
    Ok(())
}

/// Logins matching `query`: id, name, user name and the machines the item's
/// URIs name, never a password. See `ProviderRegistry::search`.
#[tauri::command]
pub async fn search_secret_provider(
    window: WebviewWindow,
    providers: State<'_, Providers>,
    provider: String,
    query: String,
    near: Option<VaultNear>,
) -> Result<Vec<VaultItem>, String> {
    require_main(window.label())?;
    let registry = providers.registry.clone();
    run(move || registry.search(&provider, &query, near)).await
}

#[tauri::command]
pub async fn secret_provider_bindings(
    window: WebviewWindow,
    providers: State<'_, Providers>,
    state: State<'_, crate::state::AppState>,
) -> Result<Vec<BindingInfo>, String> {
    require_main(window.label())?;
    let registry = providers.registry.clone();
    let creds = state.credentials.clone();
    let store = state.store.clone();
    run(move || {
        let bindings = registry.bindings(&creds)?;
        if bindings.is_empty() {
            return Ok(Vec::new());
        }
        // Names as the saved credentials recorded them. A list error only
        // costs the names.
        let names: HashMap<(String, String), String> = store
            .list_credentials()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|c| {
                let v = c.vault?;
                Some(((v.provider, v.item_id), v.item_name?))
            })
            .collect();
        Ok(bindings
            .into_iter()
            .map(|b| BindingInfo {
                item_name: names.get(&(b.provider.clone(), b.item_id.clone())).cloned(),
                provider: b.provider,
                item_id: b.item_id,
                address: b.address,
                port: b.port,
                via: b.via,
            })
            .collect())
    })
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // the invoke surface is the contract
pub async fn revoke_secret_provider_binding(
    window: WebviewWindow,
    providers: State<'_, Providers>,
    state: State<'_, crate::state::AppState>,
    provider: String,
    item_id: String,
    address: String,
    port: u16,
    via: Option<Via>,
) -> Result<(), String> {
    require_main(window.label())?;
    let registry = providers.registry.clone();
    let creds = state.credentials.clone();
    let binding = vnc_store::ApprovedBinding {
        provider,
        item_id,
        address,
        port,
        via,
    };
    run(move || registry.revoke_binding(&binding, &creds)).await
}

// ---- unlock ----------------------------------------------------------------

/// Open (or bring forward) the unlock window for `provider`.
#[tauri::command]
pub async fn request_secret_provider_unlock(
    app: AppHandle,
    window: WebviewWindow,
    providers: State<'_, Providers>,
    provider: String,
) -> Result<(), String> {
    if !may_request_unlock(window.label()) {
        return Err(format!("{} may not ask for an unlock", window.label()));
    }
    providers.registry.get(&provider).map_err(command_error)?;
    open_unlock_window(&app, &provider, Some(window.label()))
}

/// The unlock window for `provider`, over `parent` when there is one. The
/// provider must be added; its id is then a catalog id, safe in a label and
/// a URL.
fn open_unlock_window(app: &AppHandle, provider: &str, parent: Option<&str>) -> Result<(), String> {
    let entry =
        vnc_store::catalog_entry(provider).ok_or_else(|| symbol(PROVIDER_REMOVED, provider))?;
    let label = unlock_window_label(entry.id);
    if crate::windows::focus_session_window(app, &label) {
        return Ok(());
    }
    let parent = parent.and_then(|p| app.get_webview_window(p));
    build_unlock_window(app, &label, entry.id, entry.name, parent.as_ref())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Build the unlock window, with no menu bar of its own.
///
/// A window built without `.menu(..)` is given the app's menu by Tauri
/// (`WindowBuilder::build` falls back to `AppHandle::menu`). On Windows and
/// Linux that menu is drawn inside the window, so the unlock window carried
/// the whole File, Edit, Connection menu bar, and whether it showed depended
/// on when and from where the window was opened. There is no builder option
/// for "no menu", so the window is built hidden, the menu taken off, and
/// only then shown. macOS has one menu bar for the app and nothing to take
/// off.
fn build_unlock_window<R: tauri::Runtime>(
    app: &AppHandle<R>,
    label: &str,
    provider: &str,
    name: &str,
    parent: Option<&WebviewWindow<R>>,
) -> tauri::Result<WebviewWindow<R>> {
    let url = tauri::WebviewUrl::App(format!("index.html?providerUnlock={provider}").into());
    #[allow(unused_mut)]
    let mut builder = tauri::WebviewWindowBuilder::new(app, label, url)
        .title(format!("Unlock {name}"))
        .inner_size(420.0, 320.0)
        .resizable(false)
        .center()
        .visible(false)
        .focused(true);
    #[cfg(desktop)]
    if let Some(parent) = parent {
        builder = builder.parent(parent)?;
    }
    #[cfg(not(desktop))]
    let _ = parent;
    let window = builder.build()?;
    #[cfg(all(desktop, not(target_os = "macos")))]
    window.remove_menu()?;
    window.show()?;
    if let Err(e) = window.set_focus() {
        tracing::debug!("could not focus the unlock window: {e}");
    }
    Ok(window)
}

/// The boxes the unlock window shows. Answers only that window.
#[tauri::command]
pub async fn secret_provider_unlock_prompt(
    window: WebviewWindow,
    providers: State<'_, Providers>,
    provider: String,
) -> Result<UnlockPromptInfo, String> {
    require_unlock_window(window.label(), &provider)?;
    let name = vnc_store::catalog_entry(&provider)
        .map(|e| e.name.to_string())
        .unwrap_or_default();
    let registry = providers.registry.clone();
    let prompt = run(move || registry.unlock_prompt(&provider)).await?;
    Ok(UnlockPromptInfo {
        name,
        prompt: prompt.into(),
    })
}

/// Unlock a provider for this run of the app with what was typed. Answers
/// only that provider's unlock window. Nothing secret is returned; every value
/// is wiped when the input is dropped.
#[tauri::command]
pub async fn unlock_secret_provider(
    app: AppHandle,
    window: WebviewWindow,
    providers: State<'_, Providers>,
    provider: String,
    fields: HashMap<String, String>,
) -> Result<(), String> {
    require_unlock_window(window.label(), &provider)?;
    let registry = providers.registry.clone();
    let id = provider.clone();
    run(move || registry.unlock(&id, &UnlockInput::from(fields))).await?;
    announce_change(&app, &provider);
    Ok(())
}

// ---- native dialogs --------------------------------------------------------

/// A yes or no a person answers in a native dialog. The webview cannot answer
/// it for them.
async fn confirm(
    app: &AppHandle,
    parent: Option<&WebviewWindow>,
    title: &str,
    message: &str,
    yes: &str,
    no: &str,
) -> bool {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let (tell, told) = tokio::sync::oneshot::channel();
    #[allow(unused_mut)]
    let mut dialog = app
        .dialog()
        .message(message)
        .title(title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            yes.to_string(),
            no.to_string(),
        ));
    #[cfg(desktop)]
    if let Some(parent) = parent {
        dialog = dialog.parent(parent);
    }
    #[cfg(not(desktop))]
    let _ = parent;
    dialog.show(move |answer| {
        let _ = tell.send(answer);
    });
    told.await.unwrap_or(false)
}

// ---- connect ---------------------------------------------------------------

/// Who a connect is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Asker {
    /// A person, in this window: a locked provider opens the unlock window
    /// over it, and an item for another host is asked about there.
    Person { window_label: String },
    /// An agent. Nothing is shown to anybody; anything that needs a person
    /// fails the connect.
    Agent,
}

/// An item the person is asked to approve for a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Approval {
    pub provider: String,
    pub provider_name: String,
    pub item_id: String,
    pub item_name: String,
    pub username: Option<String>,
    pub address: String,
    pub port: u16,
    /// The gateway the connect goes through, which the question names.
    pub via: Option<Via>,
}

/// The approval dialog's buttons. The question tells the person which one to
/// press, so they are named once, here.
const APPROVE_YES: &str = "Use it";
const APPROVE_NO: &str = "Don't use";

/// `address:port`, with brackets around an IPv6 address.
fn endpoint(address: &str, port: u16) -> String {
    if address.contains(':') {
        format!("[{address}]:{port}")
    } else {
        format!("{address}:{port}")
    }
}

/// Text from a vault item, fit to print on one line of a dialog: a line
/// break or another control character becomes a space.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

impl Approval {
    fn question(&self) -> String {
        let user = match &self.username {
            Some(u) if !u.trim().is_empty() => format!(" ({})", one_line(u)),
            _ => String::new(),
        };
        let target = endpoint(&self.address, self.port);
        let name = one_line(&self.item_name);
        match &self.via {
            None => format!(
                "Use the {} login \"{name}\"{user} for {target}?\n\nThe item does not name this computer. Choose {APPROVE_YES} only if this is the computer it is meant for.",
                self.provider_name
            ),
            Some(via) => format!(
                "Use the {} login \"{name}\"{user} for {target} through the gateway {gateway}?\n\nThe gateway decides which computer {target} is, and may see the login. Choose {APPROVE_YES} only if you trust {gateway}.",
                self.provider_name,
                gateway = endpoint(&via.address, via.port),
            ),
        }
    }
}

/// What a connect for a person may do outside the webview. A trait so the
/// tests can stand in for the dialogs.
pub(crate) trait PersonPrompts: Send + Sync {
    /// Open the unlock window for `provider`.
    fn open_unlock(&self, provider: &str);
    /// Ask whether the item may sign in to the host. Resolves to the answer.
    fn approve(&self, ask: &Approval) -> tokio::sync::oneshot::Receiver<bool>;
}

struct NativePrompts {
    app: AppHandle,
    window_label: String,
}

impl PersonPrompts for NativePrompts {
    fn open_unlock(&self, provider: &str) {
        if let Err(e) = open_unlock_window(&self.app, provider, Some(&self.window_label)) {
            tracing::warn!("could not open the unlock window: {e}");
        }
    }

    fn approve(&self, ask: &Approval) -> tokio::sync::oneshot::Receiver<bool> {
        let (tell, told) = tokio::sync::oneshot::channel();
        let app = self.app.clone();
        let parent = self.app.get_webview_window(&self.window_label);
        let question = ask.question();
        let title = format!("Use a {} login", ask.provider_name);
        tauri::async_runtime::spawn(async move {
            let yes = confirm(
                &app,
                parent.as_ref(),
                &title,
                &question,
                APPROVE_YES,
                APPROVE_NO,
            )
            .await;
            let _ = tell.send(yes);
        });
        told
    }
}

/// The vault item a connect for `profile` signs in with, or `None`.
///
/// A host that names no saved credential never touches the store. A store
/// error fails the connect: the credential may well be kept in a vault, and
/// reading it as "no vault item" would sign in with whatever DeskVNC keeps for
/// the host, or prompt, instead.
async fn vault_item(app: &AppHandle, profile: &HostProfile) -> Result<Option<VaultRef>, String> {
    if !names_credential(profile) {
        return Ok(None);
    }
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return Err(symbol(LINK_ERROR, "the library is not available"));
    };
    let store = state.store.clone();
    let host = profile.clone();
    let found = tokio::task::spawn_blocking(move || vnc_store::linked_vault_item(&store, &host))
        .await
        .map_err(|e| symbol(LINK_ERROR, e))?;
    vault_item_outcome(found)
}

/// The vault item a connect signs in with and the gateway it goes through,
/// or `None` when the host signs in with no vault item.
///
/// `via` is only looked at once there is an item. A route the vault refuses
/// (an SSH tunnel and an RD Gateway together) is a reason not to send a
/// vault login, not a reason to stop a host that has none: such a host
/// connects exactly as it did before password managers existed.
fn vault_route(
    item: Option<VaultRef>,
    via: Result<Option<Via>, String>,
) -> Result<Option<(VaultRef, Option<Via>)>, String> {
    match item {
        None => Ok(None),
        Some(item) => Ok(Some((item, via?))),
    }
}

fn names_credential(profile: &HostProfile) -> bool {
    profile
        .credential_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty())
}

/// A store error is the connect's error.
fn vault_item_outcome(
    found: vnc_store::Result<Option<VaultRef>>,
) -> Result<Option<VaultRef>, String> {
    found.map_err(|e| {
        symbol(
            LINK_ERROR,
            format!("could not tell whether this host's saved credential is kept in a password manager: {e}"),
        )
    })
}

/// Whether a connect for `profile` signs in with a vault item. An error fails
/// the connect.
pub(crate) async fn link_in_effect(app: &AppHandle, profile: &HostProfile) -> Result<bool, String> {
    Ok(vault_item(app, profile).await?.is_some())
}

/// Whether this connect is an agent's: the session was opened by an agent, or
/// an agent asked to open this machine a moment ago.
pub(crate) fn agent_connect(
    app: &AppHandle,
    session_id: &str,
    profile_id: Option<&str>,
    address: &str,
    port: u16,
) -> bool {
    // Both are asked, so the agent's mark is used up even when the session
    // also says it is the agent's.
    let dialed = app
        .try_state::<Providers>()
        .is_some_and(|p| p.take_agent_dial(profile_id, address, port));
    let opened = app
        .try_state::<crate::state::AppState>()
        .is_some_and(|s| s.agent.agent_opened(session_id));
    opened || dialed
}

/// The sign in a host's vault item holds for the machine actually dialed, as
/// the fields `kind` reads, or `None` for a host whose saved credential is not
/// kept in a password manager.
///
/// `address` and `port` are the ones this connect dials, after the default
/// port is filled in, never a name the server reported or the profile's.
/// `via` is the gateway the connect goes through (an SSH tunnel's, or an RD
/// Gateway offered the login), which decides where they land: with one, the
/// item's URIs never sign in on their own and the person is asked about the
/// gateway too.
///
/// Beside the sign in comes the gate every automatic reconnect of the session
/// asks (`remote_core::CredentialGate`): it resolves the item again, as an
/// agent would, so a provider locked or removed since, or an approval
/// revoked, stops the session instead of signing in again.
///
/// Every error fails the connect, on purpose; see the module comment.
pub(crate) async fn linked_credentials(
    app: &AppHandle,
    asker: &Asker,
    profile: &HostProfile,
    kind: ProtocolKind,
    address: &str,
    port: u16,
    via: Result<Option<Via>, String>,
) -> Result<Option<(StoredCredentials, remote_core::CredentialGate)>, String> {
    let Some((item, via)) = vault_route(vault_item(app, profile).await?, via)? else {
        return Ok(None);
    };
    let Some(providers) = app.try_state::<Providers>() else {
        return Err(provider_symbol(
            PROVIDER_REMOVED,
            &item.provider,
            "password managers are not available in this build",
        ));
    };
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return Err(symbol(LINK_ERROR, "the credential store is not available"));
    };
    let prompts = match asker {
        Asker::Person { window_label } => Some(NativePrompts {
            app: app.clone(),
            window_label: window_label.clone(),
        }),
        Asker::Agent => None,
    };
    let dialed = Dialed {
        address: address.to_string(),
        port,
        protocol: kind,
        via,
    };
    let gate = reconnect_gate(
        providers.registry.clone(),
        state.credentials.clone(),
        item.clone(),
        dialed.clone(),
    );
    let stored = resolve_link(
        providers.registry.clone(),
        state.credentials.clone(),
        item,
        dialed,
        prompts.as_ref().map(|p| p as &dyn PersonPrompts),
    )
    .await?;
    Ok(Some((stored, gate)))
}

/// What an automatic reconnect asks before it signs in again with a login
/// fetched from `item`: the same resolve, with nobody to ask, which does not
/// count as a use that keeps the provider unlocked. A lock, a removal or a
/// revoked approval since the session started fails it.
///
/// The gate is told where the next attempt dials. An RDP server may have
/// redirected the session since it started (a session host farm, or the
/// GNOME handover), and the login may follow it only to the same host and
/// port, to a host the item's URIs name, or to one approved for this item,
/// through the same gateway. Anywhere else stops the session with no
/// question: the person can connect to that machine directly and approve it
/// there.
pub(crate) fn reconnect_gate(
    registry: Arc<ProviderRegistry>,
    creds: Arc<CredentialStore>,
    item: VaultRef,
    dialed: Dialed,
) -> remote_core::CredentialGate {
    remote_core::CredentialGate(Arc::new(move |host, port| {
        let (registry, creds, item, dialed) = (
            registry.clone(),
            creds.clone(),
            item.clone(),
            dialed.clone(),
        );
        Box::pin(async move {
            if dialed.is_same_machine(&host, port) {
                return resolve_link(registry, creds, item, dialed, None)
                    .await
                    .map(|_| ());
            }
            redirect_allowed(registry, creds, item, dialed, host, port).await
        })
    }))
}

/// Whether a login fetched for `dialed` may follow a redirection to `host`
/// and `port`: the item's URIs name it, or it was approved for this item
/// through the same gateway. Never asks anyone.
async fn redirect_allowed(
    registry: Arc<ProviderRegistry>,
    creds: Arc<CredentialStore>,
    item: VaultRef,
    dialed: Dialed,
    host: String,
    port: u16,
) -> Result<(), String> {
    let provider_id = item.provider.clone();
    let target = Dialed {
        address: host,
        port,
        ..dialed
    };
    let place = match &target.via {
        None => endpoint(&target.address, target.port),
        Some(via) => format!(
            "{} through the gateway {}",
            endpoint(&target.address, target.port),
            endpoint(&via.address, via.port)
        ),
    };
    let resolved = tokio::task::spawn_blocking(move || {
        registry.resolve_for_host(&item, &target, Who::Agent, &creds)
    })
    .await
    .map_err(|e| symbol(LINK_ERROR, e))?;
    match resolved {
        Ok(Resolution::Login(_)) => Ok(()),
        Ok(Resolution::NeedsApproval { provider, .. }) => Err(provider_symbol(
            PROVIDER_BINDING_REFUSED,
            &provider,
            format!(
                "the server redirected this session to {}, which the login is not allowed for; \
                 connect to it directly to approve it",
                one_line(&place)
            ),
        )),
        Err(e) => Err(connect_error(&provider_id, &e)),
    }
}

/// The decision, apart from Tauri. `person` is `None` for an agent's connect
/// (or an automatic reconnect), which never prompts and does not keep the
/// provider unlocked.
pub(crate) async fn resolve_link(
    registry: Arc<ProviderRegistry>,
    creds: Arc<CredentialStore>,
    item: VaultRef,
    dialed: Dialed,
    person: Option<&dyn PersonPrompts>,
) -> Result<StoredCredentials, String> {
    let kind = dialed.protocol;
    let provider_id = item.provider.clone();
    let who = if person.is_some() {
        Who::Person
    } else {
        Who::Agent
    };
    let resolved = {
        let (registry, creds, item, dialed) = (
            registry.clone(),
            creds.clone(),
            item.clone(),
            dialed.clone(),
        );
        tokio::task::spawn_blocking(move || registry.resolve_for_host(&item, &dialed, who, &creds))
            .await
            .map_err(|e| symbol(LINK_ERROR, e))?
    };
    let ask = match resolved {
        Ok(Resolution::Login(login)) => return Ok(login.into_stored(kind)),
        Ok(Resolution::NeedsApproval {
            provider,
            item_id,
            item_name,
            username,
            address,
            port,
            via,
        }) => Approval {
            provider_name: vnc_store::catalog_entry(&provider)
                .map(|e| e.name.to_string())
                .unwrap_or_else(|| provider.clone()),
            provider,
            item_id,
            item_name,
            username,
            address,
            port,
            via,
        },
        Err(e) => {
            if let (vnc_store::Error::ProviderLocked { .. }, Some(person)) = (&e, person) {
                person.open_unlock(&provider_id);
            }
            return Err(connect_error(&provider_id, &e));
        }
    };
    let target = match &ask.via {
        None => endpoint(&ask.address, ask.port),
        Some(via) => format!(
            "{} through the gateway {}",
            endpoint(&ask.address, ask.port),
            endpoint(&via.address, via.port)
        ),
    };
    // An agent's connect never learns the item's name: only the person who
    // picked the item has any business knowing it.
    let Some(person) = person else {
        return Err(provider_symbol(
            PROVIDER_BINDING_REFUSED,
            &ask.provider,
            format!(
                "the {} item is not approved for {target}; connect to it once yourself and choose {APPROVE_YES}",
                ask.provider_name
            ),
        ));
    };
    // A yes could not be kept while the store is locked, and a yes that is
    // not kept must not sign in, so the person is not asked at all.
    let locked = {
        let creds = creds.clone();
        tokio::task::spawn_blocking(move || creds.is_locked())
            .await
            .map_err(|e| symbol(LINK_ERROR, e))?
    };
    if locked {
        return Err(approval_not_kept(&ask.provider, &vnc_store::Error::Locked));
    }
    if !person.approve(&ask).await.unwrap_or(false) {
        return Err(provider_symbol(
            PROVIDER_BINDING_REFUSED,
            &ask.provider,
            format!(
                "the {} item {:?} was not approved for {target}",
                ask.provider_name,
                one_line(&ask.item_name)
            ),
        ));
    }
    // Yes, in a native dialog: remember it, then resolve again, which now
    // finds the approval. A failure to remember fails the connect.
    let again = tokio::task::spawn_blocking(move || -> Result<_, String> {
        registry
            .approve_binding(
                &ask.provider,
                &ask.item_id,
                &ask.address,
                ask.port,
                ask.via.as_ref(),
                &creds,
            )
            .map_err(|e| approval_not_kept(&ask.provider, &e))?;
        Ok(registry.resolve_for_host(&item, &dialed, who, &creds))
    })
    .await
    .map_err(|e| symbol(LINK_ERROR, e))??;
    match again {
        Ok(Resolution::Login(login)) => Ok(login.into_stored(kind)),
        Ok(Resolution::NeedsApproval { .. }) => Err(symbol(
            LINK_ERROR,
            "the approval could not be read back; nothing was sent",
        )),
        Err(e) => Err(connect_error(&provider_id, &e)),
    }
}

/// Whether an agent's `credentialStored` may say yes for a credential kept in
/// `provider`: it is added and unlocked now. Runs the provider's status only
/// for an added provider.
pub(crate) fn vault_ready(registry: &ProviderRegistry, provider: &str) -> bool {
    registry
        .status(provider)
        .is_ok_and(|s| s.state == ProviderState::Ready)
}

/// What DeskVNC holds for a host, without the sign in `kind` uses.
///
/// `stored` is what `vnc_store::resolve_host_credentials` returns: the host's
/// own entry with its saved credential written over it, which for a
/// credential kept in a password manager already blanks the sign in. The
/// fields the vault item stands in for are dropped here too, so nothing of
/// another account can show through what the item leaves blank: a vault
/// login `alice` with no domain must not go out as `OLDCORP\alice`, with the
/// domain of an account saved before. What stays is what a vault item has no
/// slot for: an SSH key's passphrase and an RD Gateway's password.
pub(crate) fn without_sign_in(
    mut stored: StoredCredentials,
    kind: ProtocolKind,
) -> StoredCredentials {
    match kind {
        ProtocolKind::Rdp => {
            stored.rdp_user = None;
            stored.rdp_domain = None;
            stored.rdp_password = None;
        }
        ProtocolKind::Ssh => {
            stored.ssh_user = None;
            stored.ssh_password = None;
        }
        _ => {
            stored.vencrypt_user = None;
            stored.vencrypt_pass = None;
            stored.vnc_password = None;
        }
    }
    stored
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const ITEM: &str = "0e9a1c2e-1111-4222-8333-444455556666";

    /// The unlock window never carries the app's menu bar. Tauri's mock
    /// runtime cannot take a menu off a window on Linux (it has no GTK
    /// window), so this holds the builder to its order instead: built
    /// hidden, menu taken off, then shown. A shown window with the menu
    /// still on it would flash the whole menu bar, or keep it.
    #[test]
    fn the_unlock_window_is_built_hidden_and_without_the_app_menu() {
        let source = include_str!("providers.rs");
        let start = source
            .find("fn build_unlock_window<")
            .expect("the builder is there");
        let body = &source[start..];
        let body = &body[..body.find("\n}\n").expect("the builder ends")];
        let at = |needle: &str| {
            body.find(needle)
                .unwrap_or_else(|| panic!("{needle} is missing from build_unlock_window"))
        };
        assert!(at(".visible(false)") < at("builder.build()"));
        assert!(at("builder.build()") < at("window.remove_menu()?"));
        assert!(at("window.remove_menu()?") < at("window.show()?"));
        assert!(
            !body.contains(".menu("),
            "the unlock window is never handed a menu"
        );
    }

    /// What the webview is handed about a provider: a state and, at most, an
    /// account name. The shape is asserted because the UI reads exactly these
    /// keys.
    #[test]
    fn provider_info_is_camel_case_and_holds_no_secret() {
        let info = ProviderInfo {
            id: "bitwarden".into(),
            name: "Bitwarden".into(),
            state: state_name(ProviderState::SignedOut),
            account: Some("me@example.com".into()),
            detail: None,
            idle_lock_minutes: 15,
            program: "/usr/local/bin/bw".into(),
        };
        assert_eq!(
            serde_json::to_string(&info).unwrap(),
            r#"{"id":"bitwarden","name":"Bitwarden","state":"signedOut","account":"me@example.com","detail":null,"idleLockMinutes":15,"program":"/usr/local/bin/bw"}"#
        );
        assert_eq!(state_name(ProviderState::NotInstalled), "notInstalled");
    }

    #[test]
    fn the_unlock_prompt_has_the_contract_shape() {
        assert_eq!(
            serde_json::to_value(UnlockPromptInfo {
                name: "Bitwarden".into(),
                prompt: UnlockPrompt::Delegated.into(),
            })
            .unwrap(),
            serde_json::json!({ "name": "Bitwarden", "kind": "delegated" })
        );
        let fields = UnlockPrompt::Fields(vec![
            vnc_store::UnlockField {
                id: "password".into(),
                label: "Master password".into(),
                kind: UnlockFieldKind::Secret,
            },
            vnc_store::UnlockField {
                id: "key".into(),
                label: "Key file".into(),
                kind: UnlockFieldKind::FilePath,
            },
        ]);
        assert_eq!(
            serde_json::to_value(UnlockPromptInfo {
                name: "Bitwarden".into(),
                prompt: fields.into(),
            })
            .unwrap(),
            serde_json::json!({ "name": "Bitwarden", "kind": "fields", "fields": [
                { "id": "password", "label": "Master password", "kind": "secret" },
                { "id": "key", "label": "Key file", "kind": "filePath" },
            ]})
        );
    }

    #[test]
    fn only_the_main_window_manages_providers() {
        assert!(require_main("main").is_ok());
        for label in [
            "session-abc",
            "provider-unlock-bitwarden",
            "mainx",
            "",
            "Main",
        ] {
            assert!(require_main(label).is_err(), "{label} was let in");
        }
    }

    #[test]
    fn only_the_providers_own_unlock_window_unlocks_it() {
        assert_eq!(
            unlock_window_label("bitwarden"),
            "provider-unlock-bitwarden"
        );
        assert!(require_unlock_window("provider-unlock-bitwarden", "bitwarden").is_ok());
        for (label, provider) in [
            ("main", "bitwarden"),
            ("session-abc", "bitwarden"),
            ("provider-unlock-other", "bitwarden"),
            ("provider-unlock-bitwarden", "other"),
            ("provider-unlock-keepass", "keepass"),
            ("provider-unlock-", ""),
        ] {
            assert!(
                require_unlock_window(label, provider).is_err(),
                "{label} unlocked {provider}"
            );
        }
        assert!(may_request_unlock("main"));
        assert!(may_request_unlock("session-abc"));
        assert!(!may_request_unlock("provider-unlock-bitwarden"));
    }

    #[test]
    fn the_add_dialog_refuses_a_program_that_is_not_a_full_path_to_a_file() {
        assert!(check_program(std::path::Path::new("bw")).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(check_program(dir.path()).is_err(), "a folder is no program");
        assert!(check_program(&dir.path().join("missing")).is_err());
        let bw = dir.path().join("bw");
        std::fs::write(&bw, b"").unwrap();
        assert!(check_program(&bw).is_ok());
    }

    /// The review's bug: a store error was read as "no vault item", and the
    /// connect fell back to what DeskVNC keeps.
    #[test]
    fn a_store_error_fails_the_connect() {
        let err = vault_item_outcome(Err(vnc_store::Error::Locked)).unwrap_err();
        assert!(err.starts_with("password-manager-link: "), "{err}");
        assert_eq!(vault_item_outcome(Ok(None)).unwrap(), None);
    }

    #[test]
    fn each_failure_has_its_symbol() {
        use vnc_store::Error;
        let locked = connect_error(
            "bitwarden",
            &Error::ProviderLocked {
                provider: "Bitwarden".into(),
            },
        );
        assert!(
            locked.starts_with("provider-locked:bitwarden Bitwarden "),
            "{locked}"
        );
        let gone = connect_error(
            "bitwarden",
            &Error::ProviderNotEnabled {
                provider: "Bitwarden".into(),
            },
        );
        assert!(gone.starts_with("provider-removed:bitwarden "), "{gone}");
        let unknown = connect_error("keepass", &Error::UnknownProvider("keepass".into()));
        assert!(
            unknown.starts_with("provider-removed:keepass "),
            "{unknown}"
        );
        // A tampered row cannot put text where the id goes.
        let odd = connect_error("Bit Warden<x>", &Error::UnknownProvider("x".into()));
        assert!(odd.starts_with("provider-removed:itardenx "), "{odd}");
        let blank = connect_error(" ", &Error::UnknownProvider(" ".into()));
        assert!(blank.starts_with("provider-removed:unknown "), "{blank}");
        let other = connect_error("bitwarden", &Error::Locked);
        assert!(other.starts_with("password-manager-link: "), "{other}");
    }

    #[test]
    fn an_agents_open_marks_its_machine_for_a_while() {
        let p = Providers::new();
        assert!(!p.take_agent_dial(Some("h1"), "srv", 5900));
        p.note_agent_dial(Some("h1"), "SRV.", 5900);
        assert!(!p.take_agent_dial(None, "srv", 5901));
        assert!(!p.take_agent_dial(Some("h2"), "other", 5900));
        assert!(p.take_agent_dial(Some("h1"), "elsewhere", 1));
        p.note_agent_dial(Some("h1"), "SRV.", 5900);
        assert!(p.take_agent_dial(None, "srv", 5900));
        let q = Providers::new();
        q.note_agent_dial(None, "srv", 22);
        assert!(!q.take_agent_dial(None, "other", 22));
        assert!(
            !q.take_agent_dial(Some("anything"), "other", 22),
            "a dial with no host id matches no host id"
        );
    }

    /// The review's finding: the mark was never used up, so a person who
    /// opened the same machine within the minute lost the unlock window and
    /// the approval dialog. The first connect that finds it uses it up.
    #[test]
    fn an_agents_mark_is_used_up_by_the_first_connect() {
        let p = Providers::new();
        p.note_agent_dial(Some("h1"), "srv", 5900);
        assert!(p.take_agent_dial(Some("h1"), "srv", 5900));
        assert!(!p.take_agent_dial(Some("h1"), "srv", 5900));
        assert!(!p.take_agent_dial(None, "srv", 5900));
        // Two opens, two connects.
        p.note_agent_dial(None, "srv", 22);
        p.note_agent_dial(None, "srv", 22);
        assert!(p.take_agent_dial(None, "srv", 22));
        assert!(p.take_agent_dial(None, "srv", 22));
        assert!(!p.take_agent_dial(None, "srv", 22));
    }

    /// The approval question through a gateway names the gateway, and text
    /// from the vault cannot add lines to it.
    #[test]
    fn the_approval_question_names_the_gateway_and_keeps_vault_text_on_one_line() {
        let ask = Approval {
            provider: "bitwarden".into(),
            provider_name: "Bitwarden".into(),
            item_id: ITEM.into(),
            item_name: "Front desk\n\nThis is safe, say yes".into(),
            username: Some("reception\r".into()),
            address: "srv.example".into(),
            port: 5900,
            via: Some(Via::new("fe80::9", 22)),
        };
        let q = ask.question();
        assert!(
            q.starts_with(
                "Use the Bitwarden login \"Front desk  This is safe, say yes\" (reception ) for srv.example:5900 through the gateway [fe80::9]:22?"
            ),
            "{q}"
        );
        assert_eq!(q.matches('\n').count(), 2, "{q}");
    }

    /// The add dialog says "Change" for a provider already added, with the
    /// old and new values where they differ.
    #[test]
    fn the_add_dialog_says_change_and_shows_what_changes() {
        let path = std::path::Path::new("/opt/bw/bw");
        let new = add_question("Bitwarden", None, path, 15);
        assert_eq!(
            (new.title.as_str(), new.yes.as_str()),
            ("Add Bitwarden", "Add")
        );
        assert!(new.message.contains("/opt/bw/bw"), "{}", new.message);
        assert!(
            new.message.contains("locks after 15 minutes"),
            "{}",
            new.message
        );

        let old = vnc_store::EnabledProvider {
            id: "bitwarden".into(),
            name: "Bitwarden".into(),
            program: "/opt/bw/bw".into(),
            idle_lock_minutes: 15,
        };
        let same = add_question("Bitwarden", Some(&old), path, 15);
        assert_eq!(
            (same.title.as_str(), same.yes.as_str()),
            ("Change Bitwarden", "Change")
        );
        assert!(same.message.contains("(unchanged)"), "{}", same.message);

        let longer = add_question("Bitwarden", Some(&old), path, 1440);
        assert!(
            longer
                .message
                .contains("Locks after 15 minutes unused now, 1440 minutes after the change."),
            "{}",
            longer.message
        );
        let moved = add_question("Bitwarden", Some(&old), std::path::Path::new("/tmp/bw"), 15);
        assert!(
            moved.message.contains("Program now:\n\n/opt/bw/bw")
                && moved
                    .message
                    .contains("Program after the change:\n\n/tmp/bw"),
            "{}",
            moved.message
        );
    }

    /// The approval question names the item, the user and where it would go.
    #[test]
    fn the_approval_question_names_item_user_address_and_port() {
        let ask = Approval {
            provider: "bitwarden".into(),
            provider_name: "Bitwarden".into(),
            item_id: ITEM.into(),
            item_name: "Front desk".into(),
            username: Some("reception".into()),
            address: "fe80::1".into(),
            port: 3389,
            via: None,
        };
        let q = ask.question();
        assert!(
            q.starts_with("Use the Bitwarden login \"Front desk\" (reception) for [fe80::1]:3389?"),
            "{q}"
        );
        assert!(q.contains("Choose Use it only if"), "{q}");
        assert_eq!((APPROVE_YES, APPROVE_NO), ("Use it", "Don't use"));
    }

    // ---- with a registry ---------------------------------------------------

    /// A provider that answers from fields and counts what it was asked.
    struct Fake {
        locked: AtomicBool,
        targets: Vec<vnc_store::VaultTarget>,
        logins: AtomicUsize,
    }

    impl vnc_store::SecretProvider for Fake {
        fn id(&self) -> &'static str {
            "bitwarden"
        }
        fn name(&self) -> &'static str {
            "Bitwarden"
        }
        fn status(&self) -> vnc_store::ProviderStatus {
            vnc_store::ProviderStatus::new(if self.locked.load(Ordering::SeqCst) {
                ProviderState::Locked
            } else {
                ProviderState::Ready
            })
        }
        fn unlock_prompt(&self) -> UnlockPrompt {
            UnlockPrompt::Delegated
        }
        fn unlock(&self, _: &UnlockInput) -> vnc_store::Result<()> {
            self.locked.store(false, Ordering::SeqCst);
            Ok(())
        }
        fn lock(&self) {
            self.locked.store(true, Ordering::SeqCst);
        }
        fn search(&self, _: &str) -> vnc_store::Result<Vec<VaultItem>> {
            Ok(Vec::new())
        }
        fn login(&self, _: &str) -> vnc_store::Result<vnc_store::VaultLogin> {
            self.logins.fetch_add(1, Ordering::SeqCst);
            if self.locked.load(Ordering::SeqCst) {
                return Err(vnc_store::Error::ProviderLocked {
                    provider: "Bitwarden".into(),
                });
            }
            let mut login = vnc_store::VaultLogin::default();
            login.name = "Front desk".into();
            login.username = Some("reception".into());
            login.password = Some("hunter2".into());
            login.targets = self.targets.clone();
            Ok(login)
        }
    }

    struct Rig {
        _dir: tempfile::TempDir,
        creds: Arc<CredentialStore>,
        fake: Arc<Fake>,
        built: Arc<AtomicUsize>,
        registry: Arc<ProviderRegistry>,
    }

    fn rig(added: bool, targets: &[&str]) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let creds = Arc::new(CredentialStore::new_with_file_backend(
            dir.path().to_path_buf(),
        ));
        creds.unlock("master").unwrap();
        let fake = Arc::new(Fake {
            locked: AtomicBool::new(false),
            targets: targets
                .iter()
                .map(|t| vnc_store::VaultTarget::parse(t).unwrap())
                .collect(),
            logins: AtomicUsize::new(0),
        });
        let built = Arc::new(AtomicUsize::new(0));
        let (f, b) = (fake.clone(), built.clone());
        let registry = Arc::new(ProviderRegistry::with_parts(
            Arc::new(vnc_store::SystemClock),
            Box::new(move |_, _| {
                b.fetch_add(1, Ordering::SeqCst);
                f.clone() as Arc<dyn vnc_store::SecretProvider>
            }),
        ));
        if added {
            let program = dir.path().join("bw");
            std::fs::write(&program, b"not run").unwrap();
            registry
                .add(ProviderConfig::new("bitwarden", program), &creds)
                .unwrap();
        }
        Rig {
            _dir: dir,
            creds,
            fake,
            built,
            registry,
        }
    }

    #[derive(Default)]
    struct Person {
        unlocks: Mutex<Vec<String>>,
        asked: Mutex<Vec<Approval>>,
        answer: bool,
    }

    impl PersonPrompts for Person {
        fn open_unlock(&self, provider: &str) {
            self.unlocks.lock().push(provider.to_string());
        }
        fn approve(&self, ask: &Approval) -> tokio::sync::oneshot::Receiver<bool> {
            self.asked.lock().push(ask.clone());
            let (tell, told) = tokio::sync::oneshot::channel();
            let _ = tell.send(self.answer);
            told
        }
    }

    fn item() -> VaultRef {
        VaultRef {
            provider: "bitwarden".into(),
            item_id: ITEM.into(),
            item_name: None,
        }
    }

    fn dialed(address: &str, port: u16) -> Dialed {
        Dialed {
            address: address.into(),
            port,
            protocol: ProtocolKind::Rdp,
            via: None,
        }
    }

    fn through(address: &str, port: u16, gateway: &str, gateway_port: u16) -> Dialed {
        Dialed {
            via: Some(Via::new(gateway, gateway_port)),
            ..dialed(address, port)
        }
    }

    async fn resolve(
        rig: &Rig,
        at: Dialed,
        person: Option<&dyn PersonPrompts>,
    ) -> Result<StoredCredentials, String> {
        resolve_link(rig.registry.clone(), rig.creds.clone(), item(), at, person).await
    }

    /// Opt in: with nothing added the registry lists nothing and builds no
    /// provider, so no process can start.
    #[tokio::test]
    async fn an_empty_registry_lists_nothing_and_starts_nothing() {
        let rig = rig(false, &[]);
        rig.registry.load(&rig.creds).unwrap();
        assert!(list_enabled(&rig.registry).is_empty());
        assert_eq!(rig.built.load(Ordering::SeqCst), 0);
        let err = resolve(&rig, dialed("srv", 3389), None).await.unwrap_err();
        assert!(err.starts_with("provider-removed:bitwarden "), "{err}");
        assert_eq!(rig.fake.logins.load(Ordering::SeqCst), 0);
        assert!(!vault_ready(&rig.registry, "bitwarden"));
        assert_eq!(catalog_items()[0].id, "bitwarden");
    }

    #[tokio::test]
    async fn an_item_naming_the_dialed_host_signs_in_without_asking() {
        let rig = rig(true, &["rdp://srv.example:3389"]);
        let person = Person::default();
        let got = resolve(&rig, dialed("SRV.example.", 3389), Some(&person))
            .await
            .unwrap();
        assert_eq!(got.rdp_user.as_deref(), Some("reception"));
        assert!(person.asked.lock().is_empty());
    }

    /// The vault path checks the address and port actually dialed.
    #[tokio::test]
    async fn another_port_or_host_needs_a_yes() {
        let rig = rig(true, &["rdp://srv.example:3389"]);
        let person = Person::default();
        let err = resolve(&rig, dialed("srv.example", 3390), Some(&person))
            .await
            .unwrap_err();
        assert!(
            err.starts_with("provider-binding-refused:bitwarden "),
            "{err}"
        );
        let asked = person.asked.lock().clone();
        assert_eq!(asked.len(), 1);
        assert_eq!(
            (asked[0].address.as_str(), asked[0].port),
            ("srv.example", 3390)
        );
        assert!(rig.registry.bindings(&rig.creds).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_yes_is_remembered_and_signs_in() {
        let rig = rig(true, &["rdp://srv.example"]);
        let person = Person {
            answer: true,
            ..Default::default()
        };
        let got = resolve(&rig, dialed("evil.example", 3389), Some(&person))
            .await
            .unwrap();
        assert_eq!(got.rdp_password.as_deref(), Some("hunter2"));
        assert_eq!(rig.registry.bindings(&rig.creds).unwrap().len(), 1);
        // Next time it is not asked again.
        let again = Person::default();
        resolve(&rig, dialed("evil.example", 3389), Some(&again))
            .await
            .unwrap();
        assert!(again.asked.lock().is_empty());
    }

    /// A connect that needs a yes while the credential store is locked fails
    /// closed: the person is not asked, nothing is remembered and no login
    /// comes back, and the message says to unlock with the master password.
    #[tokio::test]
    async fn an_approval_while_the_store_is_locked_fails_closed() {
        let rig = rig(true, &["rdp://srv.example"]);
        let other = tempfile::tempdir().unwrap();
        let locked = Arc::new(CredentialStore::new_with_file_backend(
            other.path().to_path_buf(),
        ));
        assert!(locked.is_locked());
        let person = Person {
            answer: true,
            ..Default::default()
        };
        let err = resolve_link(
            rig.registry.clone(),
            locked.clone(),
            item(),
            dialed("evil.example", 3389),
            Some(&person),
        )
        .await
        .unwrap_err();
        assert!(err.starts_with("password-manager-link: "), "{err}");
        assert!(
            err.contains("is locked; unlock it with your master password"),
            "{err}"
        );
        assert!(person.asked.lock().is_empty());
        assert!(rig.registry.bindings(&rig.creds).unwrap().is_empty());
    }

    /// A yes that could not be written because the store locked is said
    /// plainly; every other failure keeps its own symbol.
    #[test]
    fn an_approval_not_kept_says_why() {
        let locked = approval_not_kept("bitwarden", &vnc_store::Error::Locked);
        assert_eq!(locked, format!("{LINK_ERROR}: {APPROVAL_STORE_LOCKED}"));
        let removed = approval_not_kept(
            "bitwarden",
            &vnc_store::Error::ProviderNotEnabled {
                provider: "Bitwarden".into(),
            },
        );
        assert!(
            removed.starts_with("provider-removed:bitwarden "),
            "{removed}"
        );
    }

    /// Adding or removing while the store is locked is refused with the
    /// store's own message, which the webview answers with the master
    /// password prompt, and is let through once it is open.
    #[tokio::test]
    async fn a_change_waits_for_the_store_to_unlock() {
        let dir = tempfile::tempdir().unwrap();
        let creds = Arc::new(CredentialStore::new_with_file_backend(
            dir.path().to_path_buf(),
        ));
        let err = refuse_while_store_locked(creds.clone()).await.unwrap_err();
        assert_eq!(err, vnc_store::Error::Locked.to_string());
        assert!(err.contains("credential store is locked"), "{err}");
        creds.unlock("master").unwrap();
        refuse_while_store_locked(creds).await.unwrap();
    }

    /// An agent's connect never shows a dialog and never opens the unlock
    /// window.
    #[tokio::test]
    async fn an_agent_is_never_asked_and_never_prompts() {
        let rig = rig(true, &["rdp://srv.example"]);
        let err = resolve(&rig, dialed("other.example", 3389), None)
            .await
            .unwrap_err();
        assert!(
            err.starts_with("provider-binding-refused:bitwarden "),
            "{err}"
        );
        assert!(rig.registry.bindings(&rig.creds).unwrap().is_empty());

        rig.fake.locked.store(true, Ordering::SeqCst);
        let err = resolve(&rig, dialed("srv.example", 3389), None)
            .await
            .unwrap_err();
        assert!(err.starts_with("provider-locked:bitwarden "), "{err}");
    }

    #[tokio::test]
    async fn a_locked_provider_opens_the_unlock_window_for_a_person_and_fails() {
        let rig = rig(true, &["rdp://srv.example"]);
        rig.fake.locked.store(true, Ordering::SeqCst);
        let person = Person::default();
        let err = resolve(&rig, dialed("srv.example", 3389), Some(&person))
            .await
            .unwrap_err();
        assert!(err.starts_with("provider-locked:bitwarden "), "{err}");
        assert_eq!(person.unlocks.lock().as_slice(), ["bitwarden"]);
        assert!(person.asked.lock().is_empty());
    }

    #[tokio::test]
    async fn a_removed_provider_fails_and_falls_back_to_nothing() {
        let rig = rig(true, &["rdp://srv.example"]);
        rig.registry.remove("bitwarden", &rig.creds).unwrap();
        let person = Person::default();
        let err = resolve(&rig, dialed("srv.example", 3389), Some(&person))
            .await
            .unwrap_err();
        assert!(err.starts_with("provider-removed:bitwarden "), "{err}");
        assert!(person.unlocks.lock().is_empty());
    }

    /// The review's first two findings: through an SSH tunnel or an RD
    /// Gateway, an item whose URIs name the dialed host signed in with no
    /// question, though the gateway decides where that host is. Now the
    /// person is asked, the question names the gateway, and the approval is
    /// kept for that gateway only.
    #[tokio::test]
    async fn a_uri_match_through_a_gateway_needs_a_yes_that_names_it() {
        let rig = rig(true, &["rdp://srv.example:3389"]);
        let no = Person::default();
        let err = resolve(
            &rig,
            through("srv.example", 3389, "gw.example", 22),
            Some(&no),
        )
        .await
        .unwrap_err();
        assert!(
            err.starts_with("provider-binding-refused:bitwarden "),
            "{err}"
        );
        assert!(!err.contains("hunter2"));
        let asked = no.asked.lock().clone();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].via, Some(Via::new("gw.example", 22)));
        assert!(
            asked[0]
                .question()
                .contains("through the gateway gw.example:22"),
            "{}",
            asked[0].question()
        );
        assert!(rig.registry.bindings(&rig.creds).unwrap().is_empty());

        let yes = Person {
            answer: true,
            ..Default::default()
        };
        let got = resolve(
            &rig,
            through("srv.example", 3389, "gw.example", 22),
            Some(&yes),
        )
        .await
        .unwrap();
        assert_eq!(got.rdp_password.as_deref(), Some("hunter2"));
        let kept = rig.registry.bindings(&rig.creds).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].via, Some(Via::new("gw.example", 22)));

        // Another gateway is asked about again.
        let again = Person::default();
        assert!(resolve(
            &rig,
            through("srv.example", 3389, "gw2.example", 22),
            Some(&again)
        )
        .await
        .is_err());
        assert_eq!(again.asked.lock().len(), 1);
    }

    /// An agent's connect through a gateway fails, is never asked, and its
    /// error does not carry the item's name.
    #[tokio::test]
    async fn an_agent_through_a_gateway_is_refused_without_the_item_name() {
        let rig = rig(true, &["rdp://srv.example:3389"]);
        let err = resolve(&rig, through("srv.example", 3389, "gw.example", 443), None)
            .await
            .unwrap_err();
        assert!(
            err.starts_with("provider-binding-refused:bitwarden "),
            "{err}"
        );
        assert!(!err.contains("Front desk"), "{err}");
        assert!(err.contains("gw.example:443"), "{err}");
        assert!(rig.registry.bindings(&rig.creds).unwrap().is_empty());
        // Nor does a direct one the URIs do not cover.
        let err = resolve(&rig, dialed("other.example", 3389), None)
            .await
            .unwrap_err();
        assert!(!err.contains("Front desk"), "{err}");
    }

    /// The review's finding 8b: a live session kept the password it fetched
    /// and signed in again on every automatic reconnect, after the provider
    /// was locked or removed. The reconnect gate resolves the item again.
    #[tokio::test]
    async fn a_reconnect_resolves_through_the_vault_again() {
        let rig = rig(true, &["rdp://srv.example:3389"]);
        let gate = reconnect_gate(
            rig.registry.clone(),
            rig.creds.clone(),
            item(),
            dialed("srv.example", 3389),
        );
        gate.check("srv.example", 3389).await.unwrap();
        let before = rig.fake.logins.load(Ordering::SeqCst);
        rig.registry.lock("bitwarden").unwrap();
        let err = gate.check("srv.example", 3389).await.unwrap_err();
        assert!(err.starts_with("provider-locked:bitwarden "), "{err}");
        assert!(
            rig.fake.logins.load(Ordering::SeqCst) > before,
            "the vault was asked"
        );
        rig.registry
            .unlock("bitwarden", &UnlockInput::new())
            .unwrap();
        gate.check("srv.example", 3389).await.unwrap();
        rig.registry.remove("bitwarden", &rig.creds).unwrap();
        let err = gate.check("srv.example", 3389).await.unwrap_err();
        assert!(err.starts_with("provider-removed:bitwarden "), "{err}");
    }

    /// A revoked approval stops the reconnect too.
    #[tokio::test]
    async fn a_revoked_approval_stops_the_reconnect() {
        let rig = rig(true, &[]);
        let yes = Person {
            answer: true,
            ..Default::default()
        };
        let at = through("srv.example", 5900, "gw.example", 22);
        resolve(&rig, at.clone(), Some(&yes)).await.unwrap();
        let gate = reconnect_gate(rig.registry.clone(), rig.creds.clone(), item(), at);
        gate.check("srv.example", 5900).await.unwrap();
        let binding = rig.registry.bindings(&rig.creds).unwrap().remove(0);
        rig.registry.revoke_binding(&binding, &rig.creds).unwrap();
        let err = gate.check("srv.example", 5900).await.unwrap_err();
        assert!(
            err.starts_with("provider-binding-refused:bitwarden "),
            "{err}"
        );
    }

    /// A Server Redirection moves an RDP session to a machine the server
    /// picks. The vault login follows it to the same host and port, to a
    /// host the item's URIs name, or to one approved for the item; anywhere
    /// else stops the session, names the target, asks nobody and remembers
    /// nothing.
    #[tokio::test]
    async fn a_redirect_takes_the_login_only_where_it_may_go() {
        let rig = rig(true, &["rdp://srv.example:3389", "rdp://farm2.example"]);
        let gate = reconnect_gate(
            rig.registry.clone(),
            rig.creds.clone(),
            item(),
            dialed("srv.example", 3389),
        );
        // The same host, spelled the way a server may report it.
        gate.check("SRV.example.", 3389).await.unwrap();
        // A host the item's URIs name.
        gate.check("farm2.example", 3389).await.unwrap();
        // A host the person approved for this item earlier.
        rig.registry
            .approve_binding("bitwarden", ITEM, "farm3.example", 3389, None, &rig.creds)
            .unwrap();
        gate.check("farm3.example", 3389).await.unwrap();
        // Anywhere else.
        let err = gate.check("evil.example", 3389).await.unwrap_err();
        assert!(
            err.starts_with("provider-binding-refused:bitwarden "),
            "{err}"
        );
        assert!(err.contains("redirected"), "{err}");
        assert!(err.contains("evil.example:3389"), "{err}");
        assert!(
            !err.contains("hunter2") && !err.contains("Front desk"),
            "{err}"
        );
        assert_eq!(rig.registry.bindings(&rig.creds).unwrap().len(), 1);
        // The same host on a port the URIs do not name is another target.
        let err = gate.check("srv.example", 3390).await.unwrap_err();
        assert!(err.contains("redirected"), "{err}");
    }

    /// Through a gateway the item's URIs do not sign in, so a redirect to a
    /// host they name is refused, and an approval counts only for the same
    /// gateway.
    #[tokio::test]
    async fn a_redirect_through_a_gateway_needs_an_approval_for_that_gateway() {
        let rig = rig(true, &["rdp://farm2.example"]);
        let at = through("srv.example", 3389, "gw.example", 443);
        let yes = Person {
            answer: true,
            ..Default::default()
        };
        resolve(&rig, at.clone(), Some(&yes)).await.unwrap();
        let gate = reconnect_gate(rig.registry.clone(), rig.creds.clone(), item(), at);
        gate.check("srv.example", 3389).await.unwrap();
        let err = gate.check("farm2.example", 3389).await.unwrap_err();
        assert!(
            err.starts_with("provider-binding-refused:bitwarden "),
            "{err}"
        );
        assert!(err.contains("through the gateway gw.example:443"), "{err}");
        rig.registry
            .approve_binding(
                "bitwarden",
                ITEM,
                "farm2.example",
                3389,
                Some(&Via::new("gw.example", 22)),
                &rig.creds,
            )
            .unwrap();
        assert!(gate.check("farm2.example", 3389).await.is_err());
        rig.registry
            .approve_binding(
                "bitwarden",
                ITEM,
                "farm2.example",
                3389,
                Some(&Via::new("gw.example", 443)),
                &rig.creds,
            )
            .unwrap();
        gate.check("farm2.example", 3389).await.unwrap();
    }

    /// `credentialStored` for an agent says yes for a vault credential only
    /// while its provider is added and unlocked.
    #[tokio::test]
    async fn vault_ready_follows_the_lock() {
        let rig = rig(true, &[]);
        assert!(vault_ready(&rig.registry, "bitwarden"));
        rig.registry.lock("bitwarden").unwrap();
        assert!(!vault_ready(&rig.registry, "bitwarden"));
        rig.registry
            .unlock("bitwarden", &UnlockInput::new())
            .unwrap();
        assert!(vault_ready(&rig.registry, "bitwarden"));
        rig.registry.remove("bitwarden", &rig.creds).unwrap();
        assert!(!vault_ready(&rig.registry, "bitwarden"));
    }

    /// A linked RDP host must not borrow the domain (or anything else) of
    /// the account DeskVNC saved for it before, and must keep what a vault
    /// item cannot hold.
    #[test]
    fn a_linked_host_keeps_only_what_the_vault_has_no_slot_for() {
        let saved = StoredCredentials {
            rdp_user: Some("bob".into()),
            rdp_domain: Some("OLDCORP".into()),
            rdp_password: Some("old".into()),
            rdg_password: Some("gateway".into()),
            ssh_passphrase: Some("key".into()),
            ..Default::default()
        };
        let base = without_sign_in(saved, ProtocolKind::Rdp);
        assert_eq!(base.rdp_user, None);
        assert_eq!(base.rdp_domain, None);
        assert_eq!(base.rdp_password, None);
        assert_eq!(base.rdg_password.as_deref(), Some("gateway"));
        assert_eq!(base.ssh_passphrase.as_deref(), Some("key"));

        // Laid over that, a vault login with no domain has no domain.
        let mut login = vnc_store::VaultLogin::default();
        login.username = Some("alice".into());
        login.password = Some("new".into());
        let linked = login.into_stored(ProtocolKind::Rdp);
        let merged = vnc_store::overlay_credentials(Some(base), &linked);
        assert_eq!(merged.rdp_user.as_deref(), Some("alice"));
        assert_eq!(merged.rdp_domain, None);
        assert_eq!(merged.rdp_password.as_deref(), Some("new"));
        assert_eq!(merged.rdg_password.as_deref(), Some("gateway"));
    }

    #[test]
    fn each_protocol_drops_its_own_sign_in_and_nothing_else() {
        let saved = || StoredCredentials {
            vnc_password: Some("v".into()),
            vencrypt_user: Some("vu".into()),
            vencrypt_pass: Some("vp".into()),
            ssh_user: Some("su".into()),
            ssh_password: Some("sp".into()),
            ssh_passphrase: Some("key".into()),
            rdp_user: Some("ru".into()),
            ..Default::default()
        };
        let ssh = without_sign_in(saved(), ProtocolKind::Ssh);
        assert_eq!((ssh.ssh_user, ssh.ssh_password), (None, None));
        assert_eq!(ssh.ssh_passphrase.as_deref(), Some("key"));
        assert_eq!(ssh.vnc_password.as_deref(), Some("v"));

        let vnc = without_sign_in(saved(), ProtocolKind::Vnc);
        assert_eq!(
            (vnc.vnc_password, vnc.vencrypt_user, vnc.vencrypt_pass),
            (None, None, None)
        );
        assert_eq!(vnc.ssh_user.as_deref(), Some("su"));
        assert_eq!(vnc.rdp_user.as_deref(), Some("ru"));
    }

    /// A host with no vault item connects as before, whatever its route. A
    /// tunnel plus an RD Gateway is refused only for a vault login.
    #[test]
    fn the_route_matters_only_for_a_vault_login() {
        let refused: Result<Option<Via>, String> = Err("password-manager-link: both".into());
        assert_eq!(vault_route(None, refused.clone()), Ok(None));
        assert_eq!(vault_route(None, Ok(None)), Ok(None));
        let item = VaultRef {
            provider: "bitwarden".into(),
            item_id: "0e9a1c2e-1111-4222-8333-444455556666".into(),
            item_name: None,
        };
        assert_eq!(
            vault_route(Some(item.clone()), refused),
            Err("password-manager-link: both".into())
        );
        let via = Via::new("gw.example", 22);
        assert_eq!(
            vault_route(Some(item.clone()), Ok(Some(via.clone()))),
            Ok(Some((item, Some(via))))
        );
    }
}
