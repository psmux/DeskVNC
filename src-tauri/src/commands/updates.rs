//! Updates: checking GitHub Releases, telling the person, and on a Windows
//! NSIS install, downloading, verifying and installing at the next quit or
//! start. The checks themselves live in `crates/app-update`; this is the
//! wiring to settings, windows and notifications.
//!
//! Settings, in the store's KV table:
//! * `update_auto_check`, default on: look once a day.
//! * `update_auto_install`, default off: also download a new release and
//!   install it at the next quit or start.
//!
//! Nothing is installed while the app runs. A remote session is never cut
//! off by an update; the person quits, or picks Restart now.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use app_update::github::{Cache, CheckError, GitHub};
use app_update::install::Support;
use app_update::pending::{Outcome, Pending, StartAction, Store};
use app_update::release::{self, Release};
use app_update::{checksum, signature, version};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::i18n::tr;
use crate::state::AppState;

pub const AUTO_CHECK_KEY: &str = "update_auto_check";
pub const AUTO_INSTALL_KEY: &str = "update_auto_install";
const NOTIFIED_KEY: &str = "update_notified_version";

/// Pushed to every window whenever anything below changes.
pub const STATUS_EVENT: &str = "update://status";
/// Pushed once when an automatic check first finds a version.
pub const AVAILABLE_EVENT: &str = "update://available";

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const CHECK_FILE: &str = "check.json";
/// The first automatic check waits this long after start, so it never
/// competes with the sessions a person opens straight away.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(45);
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const WAKE_EVERY: Duration = Duration::from_secs(60 * 60);
/// No release installer has come near this.
const MAX_INSTALLER: u64 = 400 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckFile {
    checked_at: Option<u64>,
    cache: Cache,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Latest {
    pub version: String,
    pub notes_url: String,
    pub published_at: Option<String>,
    /// This machine's installer and the checksum file are both attached.
    pub installer_attached: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateError {
    /// offline, rateLimited, http, invalid, missingAssets, verify, install
    pub kind: &'static str,
    pub detail: String,
    pub reset_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingInfo {
    pub version: String,
    pub notes_url: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub received: u64,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub current_version: String,
    pub support: Support,
    /// Why a Windows NSIS install still can not install by itself, if so.
    pub install_blocker: Option<String>,
    pub can_install: bool,
    pub auto_check: bool,
    pub auto_install: bool,
    pub checking: bool,
    pub downloading: Option<Progress>,
    pub checked_at: Option<u64>,
    pub latest: Option<Latest>,
    pub update_available: bool,
    pub pending: Option<PendingInfo>,
    pub outcome: Outcome,
    pub error: Option<UpdateError>,
    pub releases_page: &'static str,
}

#[derive(Default)]
struct Live {
    checking: bool,
    downloading: Option<Progress>,
    error: Option<UpdateError>,
    restart: bool,
}

pub struct Updates {
    store: Store,
    live: Mutex<Live>,
    busy: AtomicBool,
}

impl Updates {
    fn new(dir: std::path::PathBuf) -> Self {
        Self {
            store: Store::new(dir),
            live: Mutex::new(Live::default()),
            busy: AtomicBool::new(false),
        }
    }

    fn check_file(&self) -> CheckFile {
        std::fs::read_to_string(self.store.dir().join(CHECK_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn save_check_file(&self, file: &CheckFile) {
        let _ = std::fs::create_dir_all(self.store.dir());
        if let Ok(bytes) = serde_json::to_vec(file) {
            let _ = std::fs::write(self.store.dir().join(CHECK_FILE), bytes);
        }
    }
}

/// The signer subject of the running build, worked out once.
fn own_signer() -> &'static Result<String, String> {
    static SIGNER: OnceLock<Result<String, String>> = OnceLock::new();
    SIGNER.get_or_init(|| signature::expected_subject().map_err(|e| e.to_string()))
}

fn setting(app: &AppHandle, key: &str, default: bool) -> bool {
    app.try_state::<AppState>()
        .and_then(|s| s.store.get_setting(key).ok().flatten())
        .map(|v| v == "true")
        .unwrap_or(default)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn user_agent() -> String {
    format!("DeskVNCViewer/{CURRENT} (+{})", app_update::RELEASES_PAGE)
}

fn latest_of(cache: &Cache) -> Option<&Release> {
    release::latest_stable(&cache.releases)
}

fn installer_attached(r: &Release) -> bool {
    release::windows_installer(r, std::env::consts::ARCH).is_some()
        && r.asset(app_update::SUMS_ASSET).is_some()
}

fn status(app: &AppHandle, u: &Updates) -> UpdateStatus {
    let support = app_update::install::support();
    let install_blocker = match (support, own_signer()) {
        (Support::Nsis, Err(e)) => Some(e.clone()),
        _ => None,
    };
    let can_install = support == Support::Nsis && install_blocker.is_none();
    let file = u.check_file();
    let latest = latest_of(&file.cache).map(|r| Latest {
        version: r.version().unwrap_or_default(),
        notes_url: r.html_url.clone(),
        published_at: r.published_at.clone(),
        installer_attached: installer_attached(r),
    });
    let update_available = latest
        .as_ref()
        .is_some_and(|l| version::is_newer(&l.version, CURRENT));
    let live = u.live.lock();
    UpdateStatus {
        current_version: CURRENT.into(),
        support,
        install_blocker,
        can_install,
        auto_check: setting(app, AUTO_CHECK_KEY, true),
        auto_install: setting(app, AUTO_INSTALL_KEY, false),
        checking: live.checking,
        downloading: live.downloading.clone(),
        checked_at: file.checked_at,
        latest,
        update_available,
        pending: u.store.load().map(|p| PendingInfo {
            version: p.version,
            notes_url: p.notes_url,
        }),
        outcome: u.store.outcome(),
        error: live.error.clone(),
        releases_page: app_update::RELEASES_PAGE,
    }
}

fn emit(app: &AppHandle) {
    if let Some(u) = app.try_state::<Arc<Updates>>() {
        let _ = app.emit(STATUS_EVENT, status(app, &u));
    }
}

fn check_error(e: CheckError) -> UpdateError {
    let (kind, reset_at) = match &e {
        CheckError::Offline(_) => ("offline", None),
        CheckError::RateLimited { reset_at } => ("rateLimited", *reset_at),
        CheckError::Http(_) => ("http", None),
        CheckError::Invalid(_) | CheckError::Io(_) => ("invalid", None),
    };
    UpdateError {
        kind,
        detail: e.to_string(),
        reset_at,
    }
}

fn verify_error(detail: impl ToString) -> UpdateError {
    UpdateError {
        kind: "verify",
        detail: detail.to_string(),
        reset_at: None,
    }
}

/// Ask GitHub, and act on the answer. `automatic` checks stay quiet about
/// failures, notify once per version, and download when the person asked for
/// automatic installs.
async fn check(app: &AppHandle, u: &Arc<Updates>, automatic: bool) -> Result<(), UpdateError> {
    if u.busy.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    u.live.lock().checking = true;
    emit(app);
    let result = async {
        let gh = GitHub::new(&user_agent()).map_err(check_error)?;
        let mut file = u.check_file();
        let cache = gh.releases(Some(&file.cache)).await.map_err(check_error)?;
        file.cache = cache;
        file.checked_at = Some(now());
        u.save_check_file(&file);
        Ok::<_, UpdateError>(file.cache)
    }
    .await;
    {
        let mut live = u.live.lock();
        live.checking = false;
        live.error = result.as_ref().err().cloned();
    }
    u.busy.store(false, Ordering::SeqCst);
    let cache = match result {
        Ok(c) => c,
        Err(e) => {
            tracing::info!(error = %e.detail, automatic, "update check failed");
            emit(app);
            return Err(e);
        }
    };
    emit(app);

    let Some(latest) = latest_of(&cache).cloned() else {
        return Ok(());
    };
    let Some(v) = latest.version() else {
        return Ok(());
    };
    if !version::is_newer(&v, CURRENT) || !automatic {
        return Ok(());
    }
    let already_told = app
        .try_state::<AppState>()
        .and_then(|s| s.store.get_setting(NOTIFIED_KEY).ok().flatten())
        .is_some_and(|told| told == v);
    let installs = setting(app, AUTO_INSTALL_KEY, false)
        && status(app, u).can_install
        && installer_attached(&latest);
    let have_it = u.store.load().is_some_and(|p| p.version == v);
    let mut ready = have_it;
    if installs && !have_it {
        match download(app, u, &latest).await {
            Ok(()) => ready = u.store.load().is_some_and(|p| p.version == v),
            Err(e) => tracing::info!(error = %e.detail, "automatic update download failed"),
        }
    }
    if !already_told {
        if ready {
            notify(
                app,
                &tr("DeskVNCViewer {version} is ready to install").replace("{version}", &v),
                &tr(
                    "It will be installed when you quit DeskVNCViewer, or the next time it starts.",
                ),
            );
        } else {
            notify(
                app,
                &tr("DeskVNCViewer {version} is available").replace("{version}", &v),
                &tr("Open Preferences, then Updates, to see what changed and to install it."),
            );
        }
    }
    if !already_told {
        if let Some(s) = app.try_state::<AppState>() {
            let _ = s.store.set_setting(NOTIFIED_KEY, &v);
        }
        let _ = app.emit(
            AVAILABLE_EVENT,
            serde_json::json!({ "version": v, "notesUrl": latest.html_url }),
        );
    }
    Ok(())
}

fn notify(app: &AppHandle, title: &str, body: &str) {
    use tauri_plugin_notification::NotificationExt;
    let _ = app.notification().builder().title(title).body(body).show();
}

/// Download this machine's installer from `r`, check it, and make it the
/// pending install.
async fn download(app: &AppHandle, u: &Arc<Updates>, r: &Release) -> Result<(), UpdateError> {
    if !status(app, u).can_install {
        return Err(UpdateError {
            kind: "install",
            detail: "this install can not update itself".into(),
            reset_at: None,
        });
    }
    if u.busy.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    u.live.lock().downloading = Some(Progress {
        received: 0,
        total: None,
    });
    emit(app);
    let result = fetch_and_verify(app, u, r).await;
    {
        let mut live = u.live.lock();
        live.downloading = None;
        live.error = result.as_ref().err().cloned();
    }
    u.busy.store(false, Ordering::SeqCst);
    if let Ok(p) = &result {
        // A newer download replaces an older one that was waiting.
        u.store.clear();
        if let Err(e) = u.store.save(p) {
            u.live.lock().error = Some(verify_error(e));
        } else {
            u.store.set_outcome(&Outcome::default());
            tracing::info!(version = %p.version, "update downloaded and verified; it installs at the next quit or start");
        }
    }
    emit(app);
    result.map(|_| ())
}

async fn fetch_and_verify(
    app: &AppHandle,
    u: &Arc<Updates>,
    r: &Release,
) -> Result<Pending, UpdateError> {
    let missing = |what: &str| UpdateError {
        kind: "missingAssets",
        detail: format!("the release has no {what}"),
        reset_at: None,
    };
    let version = r.version().ok_or_else(|| missing("version"))?;
    let installer = release::windows_installer(r, std::env::consts::ARCH)
        .ok_or_else(|| missing("installer for this computer"))?
        .clone();
    let sums_asset = r
        .asset(app_update::SUMS_ASSET)
        .ok_or_else(|| missing("SHA256SUMS.txt"))?;
    let gh = GitHub::new(&user_agent()).map_err(check_error)?;
    let sums = gh
        .text(&sums_asset.browser_download_url)
        .await
        .map_err(check_error)?;
    // Before the download, so a release whose sums leave the installer out
    // costs nothing.
    let expected = checksum::expected_hash(&sums, &installer.name).map_err(verify_error)?;

    let dest = u.store.dir().join(&installer.name);
    let mut last = 0u64;
    gh.download(
        &installer.browser_download_url,
        &dest,
        MAX_INSTALLER,
        |received, total| {
            // One event per MB is plenty for a progress bar.
            if received - last >= 1 << 20 || Some(received) == total {
                last = received;
                u.live.lock().downloading = Some(Progress { received, total });
                emit(app);
            }
        },
    )
    .await
    .map_err(check_error)?;

    let checked = (|| {
        let sha256 =
            checksum::verify_hash(&dest, &installer.name, &expected).map_err(verify_error)?;
        let signer = own_signer().clone().map_err(verify_error)?;
        signature::verify_signed_by(&dest, &signer).map_err(verify_error)?;
        Ok::<_, UpdateError>((sha256, signer))
    })();
    match checked {
        Ok((sha256, signer)) => Ok(Pending {
            version,
            installer: dest,
            asset_name: installer.name,
            sha256,
            signer,
            notes_url: r.html_url.clone(),
            attempts: 0,
        }),
        Err(e) => {
            let _ = std::fs::remove_file(&dest);
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// Start and exit.
// ---------------------------------------------------------------------------

/// First thing in setup: install an update that was left waiting, before any
/// window is in use. Returns true when the app should exit now because the
/// installer has started and will start it again.
pub fn on_start(app: &AppHandle) -> bool {
    let Ok(dir) = app.path().app_data_dir() else {
        return false;
    };
    let u = Arc::new(Updates::new(dir.join("updates")));
    app.manage(u.clone());
    if let Some(dir) = app_update::install::install_dir() {
        let removed = app_update::install::remove_old_sidecars(&dir);
        if removed > 0 {
            tracing::info!(removed, "deleted sidecars left from an update");
        }
    }
    let (action, pending) = u.store.begin_start(CURRENT);
    match action {
        StartAction::Nothing => false,
        StartAction::Installed(v) => {
            tracing::info!(version = %v, "running the update that was installed");
            false
        }
        StartAction::GiveUp(v) => {
            tracing::warn!(version = %v, "the update did not install after two tries; dropped");
            false
        }
        StartAction::Install => {
            let Some(p) = pending else { return false };
            let args: Vec<String> = std::env::args().skip(1).collect();
            match app_update::install::launch(&p, true, &args) {
                Ok(()) => {
                    tracing::info!(version = %p.version, "installing the waiting update before start");
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = w.hide();
                    }
                    true
                }
                Err(e) => {
                    tracing::warn!(error = %e, "the waiting update could not be installed; dropped");
                    u.store.clear();
                    u.store.set_outcome(&Outcome {
                        installed: None,
                        failed: Some(p.version.clone()),
                    });
                    u.live.lock().error = Some(UpdateError {
                        kind: "install",
                        detail: e.to_string(),
                        reset_at: None,
                    });
                    false
                }
            }
        }
    }
}

/// The background check: a while after start, then once a day while the app
/// runs, whenever the setting is on.
pub fn spawn_scheduler(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_DELAY).await;
        loop {
            if let Some(u) = app.try_state::<Arc<Updates>>().map(|s| s.inner().clone()) {
                let due = u
                    .check_file()
                    .checked_at
                    .is_none_or(|t| now().saturating_sub(t) >= CHECK_EVERY.as_secs());
                if setting(&app, AUTO_CHECK_KEY, true) && due {
                    let _ = check(&app, &u, true).await;
                }
            }
            tokio::time::sleep(WAKE_EVERY).await;
        }
    });
}

/// Last thing at exit: start a waiting installer. The app is closing anyway,
/// so no session is cut off by it.
pub fn on_exit(app: &AppHandle) {
    let Some(u) = app.try_state::<Arc<Updates>>() else {
        return;
    };
    let Some(p) = u.store.load() else {
        return;
    };
    let relaunch = u.live.lock().restart;
    let args: Vec<String> = std::env::args().skip(1).collect();
    match app_update::install::launch(&p, relaunch, &args) {
        Ok(()) => {
            tracing::info!(version = %p.version, relaunch, "installing the update as the app quits")
        }
        Err(e) => {
            tracing::warn!(error = %e, "the update could not be started at exit; the next start tries again");
        }
    }
}

// ---------------------------------------------------------------------------
// Commands.
// ---------------------------------------------------------------------------

fn updates(app: &AppHandle) -> Result<Arc<Updates>, String> {
    app.try_state::<Arc<Updates>>()
        .map(|s| s.inner().clone())
        .ok_or_else(|| "updates are not available".to_string())
}

/// Everything the Updates pane shows.
#[tauri::command]
pub async fn update_status(app: AppHandle) -> Result<UpdateStatus, String> {
    let u = updates(&app)?;
    Ok(status(&app, &u))
}

/// Check now, because the person asked. Errors come back in the status.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<UpdateStatus, String> {
    let u = updates(&app)?;
    let _ = check(&app, &u, false).await;
    Ok(status(&app, &u))
}

/// Download and verify the newest release, to install at the next quit or
/// start.
#[tauri::command]
pub async fn update_download(app: AppHandle) -> Result<UpdateStatus, String> {
    let u = updates(&app)?;
    let cache = u.check_file().cache;
    let Some(latest) = latest_of(&cache).cloned() else {
        return Err("there is no release to download; check for updates first".into());
    };
    if !latest
        .version()
        .is_some_and(|v| version::is_newer(&v, CURRENT))
    {
        return Err("this is already the newest version".into());
    }
    let _ = download(&app, &u, &latest).await;
    Ok(status(&app, &u))
}

/// Quit now and install the waiting update, then start again. The webview
/// asks the person first when sessions are open.
#[tauri::command]
pub async fn update_restart(app: AppHandle) -> Result<(), String> {
    let u = updates(&app)?;
    if u.store.load().is_none() {
        return Err("no update is waiting".into());
    }
    u.live.lock().restart = true;
    app.exit(0);
    Ok(())
}

/// Drop the waiting update and its installer.
#[tauri::command]
pub async fn update_discard(app: AppHandle) -> Result<UpdateStatus, String> {
    let u = updates(&app)?;
    u.store.clear();
    emit(&app);
    Ok(status(&app, &u))
}

/// Re-broadcast after a setting changed, so every window shows it.
pub fn setting_changed(app: &AppHandle, key: &str) {
    if key == AUTO_CHECK_KEY || key == AUTO_INSTALL_KEY {
        emit(app);
    }
}
