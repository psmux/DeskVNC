//! Updates: checking GitHub Releases and telling the person when a newer
//! stable release is out. The check itself lives in `crates/app-update`; this
//! is the wiring to settings, windows and notifications.
//!
//! Nothing is downloaded or installed. The Updates tab, the notification and
//! the notice in the window all lead to the release page on GitHub, and
//! people download the new version there.
//!
//! Settings, in the store's KV table:
//! * `update_auto_check`, default on: look once a day.
//! * `update_notified_version`: the last version a notification was shown
//!   for, so each version is announced once.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use app_update::github::{Cache, CheckError, GitHub};
use app_update::release::{self, Release};
use app_update::version;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::i18n::tr;
use crate::state::AppState;

pub const AUTO_CHECK_KEY: &str = "update_auto_check";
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
/// The id the new release notification is shown with, so a click on it can
/// be told from a click on any other notification of this app.
const NOTIFICATION_ID: i32 = 102_001;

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
    /// The release page on GitHub, where the downloads are.
    pub notes_url: String,
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateError {
    /// offline, rateLimited, http, invalid
    pub kind: &'static str,
    pub detail: String,
    pub reset_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub current_version: String,
    pub auto_check: bool,
    pub checking: bool,
    pub checked_at: Option<u64>,
    pub latest: Option<Latest>,
    pub update_available: bool,
    pub error: Option<UpdateError>,
    pub releases_page: &'static str,
}

#[derive(Default)]
struct Live {
    checking: bool,
    error: Option<UpdateError>,
}

pub struct Updates {
    dir: std::path::PathBuf,
    live: Mutex<Live>,
    busy: AtomicBool,
    /// The release page the last notification was about.
    notified_url: Mutex<Option<String>>,
}

impl Updates {
    fn new(dir: std::path::PathBuf) -> Self {
        Self {
            dir,
            live: Mutex::new(Live::default()),
            busy: AtomicBool::new(false),
            notified_url: Mutex::new(None),
        }
    }

    fn check_file(&self) -> CheckFile {
        std::fs::read_to_string(self.dir.join(CHECK_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn save_check_file(&self, file: &CheckFile) {
        let _ = std::fs::create_dir_all(&self.dir);
        if let Ok(bytes) = serde_json::to_vec(file) {
            let _ = std::fs::write(self.dir.join(CHECK_FILE), bytes);
        }
    }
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

fn status(app: &AppHandle, u: &Updates) -> UpdateStatus {
    let file = u.check_file();
    let latest = latest_of(&file.cache).map(|r| Latest {
        version: r.version().unwrap_or_default(),
        notes_url: r.html_url.clone(),
        published_at: r.published_at.clone(),
    });
    let update_available = latest
        .as_ref()
        .is_some_and(|l| version::is_newer(&l.version, CURRENT));
    let live = u.live.lock();
    UpdateStatus {
        current_version: CURRENT.into(),
        auto_check: setting(app, AUTO_CHECK_KEY, true),
        checking: live.checking,
        checked_at: file.checked_at,
        latest,
        update_available,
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
        CheckError::Invalid(_) => ("invalid", None),
    };
    UpdateError {
        kind,
        detail: e.to_string(),
        reset_at,
    }
}

/// Ask GitHub, and act on the answer. An `automatic` check notifies once per
/// version; a check the person asked for only updates the tab.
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
    if already_told {
        return Ok(());
    }
    *u.notified_url.lock() = Some(latest.html_url.clone());
    notify(
        app,
        &tr("DeskVNCViewer {version} is available").replace("{version}", &v),
        &tr("Click to open the release page on GitHub and download it there."),
    );
    if let Some(s) = app.try_state::<AppState>() {
        let _ = s.store.set_setting(NOTIFIED_KEY, &v);
    }
    let _ = app.emit(
        AVAILABLE_EVENT,
        serde_json::json!({ "version": v, "notesUrl": latest.html_url }),
    );
    Ok(())
}

fn notify(app: &AppHandle, title: &str, body: &str) {
    use tauri_plugin_notification::NotificationExt;
    let _ = app
        .notification()
        .builder()
        .id(NOTIFICATION_ID)
        .title(title)
        .body(body)
        .show();
}

/// Open a release page in the browser. Anything that is not a page of this
/// project's releases opens the releases list instead.
fn open_release_page(app: &AppHandle, url: Option<&str>) {
    use tauri_plugin_opener::OpenerExt;
    let url = url
        .filter(|u| app_update::is_release_page(u))
        .unwrap_or(app_update::RELEASES_PAGE);
    if let Err(e) = app.opener().open_url(url, None::<&str>) {
        tracing::warn!("failed to open {url}: {e}");
    }
}

/// Set up the update check: the state the commands read, the click on the
/// new release notification, and the background check. Called once from
/// setup.
pub fn init(app: &AppHandle) {
    let Ok(dir) = app.path().app_data_dir() else {
        return;
    };
    let u = Arc::new(Updates::new(dir.join("updates")));
    app.manage(u.clone());

    use tauri_plugin_notification::NotificationExt;
    let handle = app.clone();
    let _ = app.notification().on_action(move |action| {
        let ours = action.action_id() == "tap"
            && action
                .notification()
                .is_some_and(|n| n.id() == NOTIFICATION_ID);
        if ours {
            let url = u.notified_url.lock().clone();
            open_release_page(&handle, url.as_deref());
        }
    });

    spawn_scheduler(app);
}

/// The background check: a while after start, then once a day while the app
/// runs, whenever the setting is on.
fn spawn_scheduler(app: &AppHandle) {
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

/// Re-broadcast after a setting changed, so every window shows it.
pub fn setting_changed(app: &AppHandle, key: &str) {
    if key == AUTO_CHECK_KEY {
        emit(app);
    }
}
