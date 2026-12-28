//! Native shortcut pass-through: Tier 2 keyboard capture (PRD/06 §3).
//!
//! `vnc-input-capture` owns the platform hooks; this module owns the *policy*
//! around them, which session holds the grab, when it is armed and released,
//! and how intercepted keys reach the session's RFB stream.
//!
//! # Data path
//!
//! The capture backend pushes [`CapturedKey`]s onto a crossbeam channel. A
//! forwarder thread turns each one into the same `ClientCommand::Key` the
//! webview's `send_input` path produces, so intercepted shortcuts travel the
//! ordinary route, including `vnc-core`'s QEMU extended-key-event encoding and
//! its pressed-key tracking, which is what makes release-all-on-blur cover
//! captured keys too.
//!
//! # Safety
//!
//! A grab that outlives the user's intent is the worst failure this feature
//! has, so capture is released on **every** exit: session-window blur, window
//! close, session disconnect, app exit, a panic in the capture thread (handled
//! inside the crate), and the `Ctrl+Alt+Shift+Esc` global shortcut.
//!
//! Blur only *disarms*, the session that the user turned pass-through on for
//! is remembered in `desired`, so focusing the window again re-arms it without
//! a second permission dance. Anything that clears `desired` is a real "off".

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use tauri::{AppHandle, Emitter, Manager, State};
use vnc_core::ClientCommand;
use vnc_input_capture::{
    CaptureController, CaptureStatus, CapturedKey, Error as CaptureError, NoopCapture,
};

use crate::state::AppState;
use crate::windows::validate_session_id;

/// Managed capture state. Held as an `Arc` so commands can hand it to a
/// blocking task without borrowing Tauri's `State`.
pub struct CaptureState {
    controller: Mutex<CaptureController>,
    /// The sessions the user has pass-through switched ON for. Survives blur so
    /// capture can re-arm on focus; cleared by every real "off".
    desired: Mutex<Desires>,
}

/// Who capture belongs to: a session, and the webview that asked for it.
///
/// The window label used to be reconstructed from the session id, every
/// session had a window called `session-<id>`. A session shown as a tab lives
/// in `main` next to every other tab, so there is nothing to reconstruct: the
/// label is recorded here when pass-through is switched on, and the focus
/// hooks below look it up.
///
/// One per window, by window label. A single slot for the whole app let a
/// session connecting in one window push out the one holding the grab in
/// another, whose blur then no longer released anything.
#[derive(Default)]
struct Desires(HashMap<String, String>);

impl Desires {
    fn want(&mut self, window_label: &str, session_id: &str) {
        self.forget_session(session_id);
        self.0
            .insert(window_label.to_string(), session_id.to_string());
    }

    fn for_window(&self, window_label: &str) -> Option<String> {
        self.0.get(window_label).cloned()
    }

    fn forget_session(&mut self, session_id: &str) {
        self.0.retain(|_, s| s != session_id);
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

impl CaptureState {
    /// Build the capture state and start the forwarder thread.
    ///
    /// Never installs a hook: [`vnc_input_capture::create`] only constructs a
    /// backend, and capture is strictly opt-in (PRD/06 §3, no Accessibility
    /// prompt at first launch).
    pub fn new(app: &AppHandle) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded::<CapturedKey>();
        let backend = match vnc_input_capture::create(tx) {
            Ok(backend) => backend,
            Err(e) => {
                // Degrade to a backend that reports Inactive rather than
                // failing app startup over an optional feature.
                tracing::warn!("keyboard capture unavailable: {e}");
                Box::new(NoopCapture::inactive())
            }
        };

        spawn_forwarder(app.clone(), rx);

        Self {
            controller: Mutex::new(CaptureController::new(backend)),
            desired: Mutex::new(Desires::default()),
        }
    }

    fn status(&self) -> CaptureStatus {
        self.controller.lock().status()
    }

    /// Session id currently holding the grab.
    fn owner(&self) -> Option<String> {
        self.controller.lock().owner().map(str::to_string)
    }

    /// Session the user wants capture for in this window, grabbed or not.
    fn desired(&self, window_label: &str) -> Option<String> {
        self.desired.lock().for_window(window_label)
    }
}

/// Turn intercepted keys into RFB key events for the owning session.
///
/// Runs until the backend's sender is dropped (app shutdown). Every step is
/// best-effort: a key that arrives while no session owns capture, or for a
/// session that just ended, is dropped rather than queued.
fn spawn_forwarder(app: AppHandle, rx: crossbeam_channel::Receiver<CapturedKey>) {
    let spawned = std::thread::Builder::new()
        .name("vnc-capture-forward".into())
        .spawn(move || {
            while let Ok(key) = rx.recv() {
                let Some(capture) = app.try_state::<Arc<CaptureState>>() else {
                    continue;
                };
                let Some(session_id) = capture.owner() else {
                    continue;
                };
                let Some(state) = app.try_state::<AppState>() else {
                    continue;
                };
                let Ok(sender) = state.command_sender(&session_id) else {
                    continue;
                };
                // `blocking_send`, not `try_send`, and this is the same
                // choice `send_input` makes for key events
                // (`commands/session.rs`): a key event is never safe to shed.
                // `try_send` drops it silently when the 256-slot command queue
                // is momentarily full, and the event most likely to be dropped
                // is the one that matters most, because the queue fills when
                // the session is stalled and a stalled session is exactly when
                // a user mashes and then lets go. A dropped key RELEASE leaves
                // a modifier held down on the remote machine, which is the
                // precise failure `release_all_input` exists to clean up
                // after; better to make the forwarder wait for room.
                //
                // Blocking here is safe and it is bounded in the way that
                // matters. This is a dedicated OS thread with no async runtime
                // on it, so `blocking_send` parks the thread rather than
                // panicking; keys that arrive meanwhile queue on the crossbeam
                // channel behind it, in order, so a press and its release
                // cannot be separated or reordered. A session that has really
                // gone away drops its receiver and this returns an error
                // immediately rather than waiting.
                let _ = sender.blocking_send(ClientCommand::Key {
                    keysym: key.keysym,
                    // The XT scancode drives the layout-independent QEMU
                    // extended-key-event path (PRD/06 §2.2).
                    keycode: Some(key.scancode),
                    down: key.down,
                });
            }
            tracing::debug!("capture forwarder stopped");
        });
    if let Err(e) = spawned {
        tracing::error!("could not start the capture forwarder thread: {e}");
    }
}

/// Broadcast a status change so every window's capture indicator agrees
/// (PRD/06 §3: the user must always know their keyboard is grabbed).
fn emit_status(app: &AppHandle, status: CaptureStatus, session_id: Option<&str>) {
    let payload = serde_json::json!({
        "status": status,
        "sessionId": session_id,
    });
    let _ = app.emit("capture://event", payload);
}

/// Map a capture error onto a status the UI can render.
///
/// A missing permission or an unsupported platform is a *state*, not a failure:
/// the UI turns them into the onboarding and "why this can't work here" panels.
/// Only genuine backend faults surface as a rejected command.
fn status_or_error(result: Result<CaptureStatus, CaptureError>) -> Result<CaptureStatus, String> {
    match result {
        Ok(status) => Ok(status),
        Err(CaptureError::PermissionRequired) => Ok(CaptureStatus::PermissionRequired),
        Err(CaptureError::Unsupported(reason)) => Ok(CaptureStatus::Unsupported { reason }),
        Err(CaptureError::Backend(message)) => Err(message),
    }
}

/// Windows does not arm and disarm the grab on window focus at all.
///
/// It used to, and that is why Alt+Tab and Win+Tab never reached the remote.
/// tao reports a window as focused only while its top level `HWND` holds the
/// keyboard focus, and wry answers that `WM_SETFOCUS` by moving the focus into
/// the WebView2 child, which is where the session's keystrokes go. So every
/// activation was a `Focused(true)` followed at once by a `Focused(false)`,
/// and the blur handler uninstalled the hook right after the re-arm, while
/// the badge could still say captured.
///
/// Instead the hook stays installed for as long as pass-through is on and
/// checks for itself that the session's window is the foreground window before
/// it swallows anything (`set_target_window` in `vnc_input_capture`). macOS
/// and Linux keep the focus driven behaviour.
const FOREGROUND_GATED: bool = cfg!(target_os = "windows");

/// Is this window the one the user is typing into? "Cannot tell" is no: a
/// grab that is late costs a click, one that is wrong costs the keyboard.
fn in_front(window: &tauri::WebviewWindow) -> bool {
    window.is_focused().unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Turn pass-through ON for a session and grab the keyboard.
///
/// Returns the resulting status; `permission-required` and `unsupported` are
/// normal returns, not errors.
#[tauri::command]
pub async fn capture_start(
    app: AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, Arc<CaptureState>>,
    session_id: String,
) -> Result<CaptureStatus, String> {
    validate_session_id(&session_id)?;
    let capture = state.inner().clone();
    let id = session_id.clone();
    // Whichever webview asked is the one whose focus arms the grab, a session
    // window of its own, or `main` when the session is a tab.
    let window_label = window.label().to_string();

    // Installing a hook spawns a thread and waits briefly for it to report;
    // that must not happen on the main thread.
    // The native window whose foreground the Windows grab is gated on. No
    // handle means no gate, and an ungated grab would take keys typed into
    // every other application, so refuse rather than start one.
    #[cfg(target_os = "windows")]
    let native = match window.hwnd() {
        Ok(h) if !h.0.is_null() => Some(h.0 as isize),
        _ => {
            return Ok(CaptureStatus::Unsupported {
                reason: "could not find this window's handle, so shortcuts stay local",
            })
        }
    };
    #[cfg(not(target_os = "windows"))]
    let native: Option<isize> = None;

    // A session can connect while the user is in another application: an agent
    // opened it, or it reconnected by itself. Grabbing then would take the
    // shortcuts from that application, and the blur that gives them back never
    // comes, since a window that is not in front cannot lose the focus. So
    // only the wish is recorded, and the focus hook arms it.
    if !FOREGROUND_GATED && !in_front(&window) {
        capture.desired.lock().want(&window_label, &session_id);
        let status = capture.status();
        tracing::info!(session = %session_id, "keyboard capture waits for the window to be in front");
        // The user may have come to the window since it was asked about.
        if in_front(&window) {
            rearm_for_window(&app, window.label());
            return Ok(state.status());
        }
        emit_status(&app, status, Some(&session_id));
        return Ok(status);
    }

    let status = tauri::async_runtime::spawn_blocking(move || {
        let mut controller = capture.controller.lock();
        controller.set_target_window(native);
        let result = controller.start(&id);
        if result.is_ok() {
            capture.desired.lock().want(&window_label, &id);
        }
        status_or_error(result)
    })
    .await
    .map_err(|e| e.to_string())??;

    tracing::info!(session = %session_id, ?status, "keyboard capture requested");
    // The window may have lost the focus while the hook was being installed,
    // before there was anything for the blur to release.
    if !FOREGROUND_GATED && !in_front(&window) {
        disarm_for_window(&app, window.label());
        return Ok(state.status());
    }
    emit_status(&app, status, Some(&session_id));
    Ok(status)
}

/// Turn pass-through OFF for a session. A stop from a session that does not own
/// capture is a no-op, not an error.
#[tauri::command]
pub async fn capture_stop(
    app: AppHandle,
    state: State<'_, Arc<CaptureState>>,
    session_id: String,
) -> Result<CaptureStatus, String> {
    validate_session_id(&session_id)?;
    let capture = state.inner().clone();
    let id = session_id.clone();

    let status = tauri::async_runtime::spawn_blocking(move || {
        capture.desired.lock().forget_session(&id);
        capture.controller.lock().stop(&id)
    })
    .await
    .map_err(|e| e.to_string())?;

    tracing::info!(session = %session_id, "keyboard capture released");
    emit_status(&app, status, Some(&session_id));
    Ok(status)
}

/// Current capture status (drives the toolbar indicator).
#[tauri::command]
pub fn capture_status(state: State<'_, Arc<CaptureState>>) -> CaptureStatus {
    state.status()
}

/// Is the OS permission capture needs already granted? Never prompts.
#[tauri::command]
pub fn capture_permission_granted() -> bool {
    vnc_input_capture::permission_granted()
}

/// Ask the OS to prompt for the capture permission (macOS Accessibility).
///
/// Only ever called from the UI's explicit "Open permission settings" action,
/// after the explanation, never at launch (PRD/06 §3).
#[tauri::command]
pub fn capture_request_permission() {
    vnc_input_capture::request_permission();
}

// ---------------------------------------------------------------------------
// Auto-release hooks, called from `lib.rs`
// ---------------------------------------------------------------------------

/// Disarm capture because its window lost focus, keeping the user's intent so
/// focusing the window again re-arms it.
///
/// Called for *every* window, not only session windows: the label recorded
/// when pass-through was switched on is what decides whether this blur is the
/// one that matters, which is the only thing that still works when the session
/// is a tab inside `main`.
pub fn disarm_for_window(app: &AppHandle, window_label: &str) {
    if FOREGROUND_GATED {
        return;
    }
    let Some(capture) = app.try_state::<Arc<CaptureState>>() else {
        return;
    };
    let Some(session_id) = capture.desired(window_label) else {
        return;
    };
    if capture.owner().as_deref() != Some(session_id.as_str()) {
        return;
    }
    let status = capture.controller.lock().release();
    tracing::debug!(session = %session_id, "capture disarmed (window blurred)");
    emit_status(app, status, Some(&session_id));
}

/// Re-arm capture when the window the user enabled pass-through for regains
/// focus. Silent on failure, a permission revoked in the meantime shows up
/// through the status event, not an error dialog.
///
/// Switching *tabs* is not a focus change, so the tab that goes to the back
/// releases capture from the frontend (see `ui/src/screens/Session.tsx`); this
/// hook only covers the whole window losing and regaining focus.
pub fn rearm_for_window(app: &AppHandle, window_label: &str) {
    if FOREGROUND_GATED {
        return;
    }
    let Some(capture) = app.try_state::<Arc<CaptureState>>() else {
        return;
    };
    let Some(session_id) = capture.desired(window_label) else {
        return;
    };
    let status = match capture.controller.lock().start(&session_id) {
        Ok(status) => status,
        Err(e) => {
            tracing::warn!(session = %session_id, "could not re-arm capture: {e}");
            CaptureStatus::Inactive
        }
    };
    emit_status(app, status, Some(&session_id));
}

/// Fully release capture for a session (disconnect, window close, view-only).
pub fn release_for_session(app: &AppHandle, session_id: &str) {
    let Some(capture) = app.try_state::<Arc<CaptureState>>() else {
        return;
    };
    capture.desired.lock().forget_session(session_id);
    let status = capture.controller.lock().stop(session_id);
    emit_status(app, status, Some(session_id));
}

/// Fully release capture when the window that holds it goes away.
///
/// A window with no grab against its name is left alone, so this is safe to
/// call for every window close and every destroy.
pub fn release_for_window(app: &AppHandle, window_label: &str) {
    let Some(capture) = app.try_state::<Arc<CaptureState>>() else {
        return;
    };
    if let Some(session_id) = capture.desired(window_label) {
        release_for_session(app, &session_id);
    }
}

/// The escape hatch: force-release from anywhere, whoever owns it.
///
/// Wired to `Ctrl+Alt+Shift+Esc`. Clears the remembered intent
/// too, so a window regaining focus cannot silently re-grab the keyboard the
/// user just fought free of.
///
/// Announced with no session id, which is what tells every open session to
/// turn its pass-through switch off, and so to remember it as off. Naming the
/// owner here left the switch on, and the next connection grabbed again.
pub fn force_release(app: &AppHandle) {
    if let Some(status) = drop_grab(app) {
        emit_status(app, status, None);
    }
}

/// Release on the way out of the app. Silent, because quitting is not the user
/// saying they want pass-through off next time.
pub fn release_on_exit(app: &AppHandle) {
    let _ = drop_grab(app);
}

fn drop_grab(app: &AppHandle) -> Option<CaptureStatus> {
    let capture = app.try_state::<Arc<CaptureState>>()?;
    let was_owned = capture.owner();
    capture.desired.lock().clear();
    let status = capture.controller.lock().release();
    tracing::warn!(session = ?was_owned, "keyboard capture force-released");
    Some(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_connecting_elsewhere_does_not_push_out_the_one_with_the_grab() {
        let mut d = Desires::default();
        d.want("session-a", "a");
        d.want("main", "b");
        assert_eq!(d.for_window("session-a").as_deref(), Some("a"));
        assert_eq!(d.for_window("main").as_deref(), Some("b"));
        d.forget_session("b");
        assert_eq!(d.for_window("main"), None);
        assert_eq!(d.for_window("session-a").as_deref(), Some("a"));
    }

    #[test]
    fn a_session_moved_to_another_window_is_wanted_there_only() {
        let mut d = Desires::default();
        d.want("main", "a");
        d.want("session-a", "a");
        assert_eq!(d.for_window("main"), None);
        assert_eq!(d.for_window("session-a").as_deref(), Some("a"));
    }

    #[test]
    fn permission_and_unsupported_are_states_not_errors() {
        assert_eq!(
            status_or_error(Err(CaptureError::PermissionRequired)),
            Ok(CaptureStatus::PermissionRequired)
        );
        assert_eq!(
            status_or_error(Err(CaptureError::Unsupported("wayland"))),
            Ok(CaptureStatus::Unsupported { reason: "wayland" })
        );
        assert_eq!(
            status_or_error(Err(CaptureError::Backend("boom".into()))),
            Err("boom".to_string())
        );
        assert_eq!(
            status_or_error(Ok(CaptureStatus::Active)),
            Ok(CaptureStatus::Active)
        );
    }
}
