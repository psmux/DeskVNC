//! Get help: this computer shared over Boundary, from inside DeskVNC.
//!
//! Everything DeskVNC Support does for the person being helped is here too,
//! so someone who already has DeskVNC needs nothing else: a code or an
//! invitation, approving the helper, control and their tools as separate
//! choices, what the tools did, pairing, and unattended access with its
//! helpers, password and start at sign in.
//!
//! Both apps keep their files in the same Boundary data folder. A computer
//! with both has one ID, one list of paired helpers and one connection mode,
//! and a lock lets only one of them answer unattended connections at a time.
//!
//! The model is polled, the way the Support app's window polls it: a task
//! drains the session, the listener and the code service every 150 ms, and
//! the main window is sent a fresh [`View`] whenever it changed. Every
//! command polls and sends straight after it acts, so nothing waits a tick.

use boundary_provision::{autostart, network::Profile};
use boundary_session::{
    permissions::{Permission, Permissions, RunAs},
    unattended::{self, Access, Listener, Notice, SecretKey, MIN_PASSWORD},
    Approval, Event, Session,
};
use parking_lot::Mutex;
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

/// The event the main window listens on for a new [`View`].
pub const SUPPORT_EVENT: &str = "support://state";
/// How many lines of what a helper's tools did are kept on screen.
const ACTIVITY_LINES: usize = 8;
/// DeskVNC's own sign in entry, separate from DeskVNC Support's.
const AUTOSTART: autostart::Entry = autostart::Entry {
    name: "DeskVNC",
    label: "com.deskvncviewer.desktop.background",
    file: "deskvnc",
};
/// How often a switched on but stopped listener tries again, for when
/// DeskVNC Support held the lock and has since quit.
const RETRY: Duration = Duration::from_secs(15);

pub struct Support {
    model: Mutex<Model>,
    /// The last view sent, so an unchanged one is not sent again.
    sent: Mutex<serde_json::Value>,
}

struct Pending {
    name: String,
    peer: String,
    tools: bool,
    /// The helper can take what the person copies.
    clipboard: bool,
    answer: oneshot::Sender<Approval>,
}

/// The time, in seconds, of the last pairing from the sign in screen that
/// was saved. The same file DeskVNC Support keeps, so neither saves one twice.
const PAIRINGS_MERGED: &str = "sign-in-screen-pairings-merged";
/// Answered the notice about what the password allows. Shared with Support.
const PASSWORD_NOTICE: &str = "password-list-notice-dismissed";
/// Said Not now to setting up the copy at the sign in screen. Shared with
/// Support.
const LOGIN_NOTICE: &str = "sign-in-screen-notice-dismissed";

/// A helper the copy at the sign in screen still serves.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SignInSession {
    peer: String,
    name: String,
}

/// A helper connected with nobody's approval, held so the person at the
/// computer can see it and end it.
struct Active {
    /// Stays the same for the whole session, so a click lands on the helper
    /// it was meant for even if another one left in the meantime.
    id: u64,
    name: String,
    control: bool,
    tools: bool,
    activity: Vec<String>,
    session: Session,
}

/// A helper that is not paired, and has no password, asking to come in by
/// this computer's ID. Nobody answering within a minute turns them away.
struct Ask {
    name: String,
    peer: String,
    tools: bool,
    answer: Reply,
}

/// Where the person's answer about a helper goes.
enum Reply {
    /// To this app's own listener.
    Local(oneshot::Sender<unattended::Asked>),
    /// To the copy DeskVNC Support's service runs, which has no window to
    /// ask in and passed the question on: the question's id.
    Service(u64),
}

impl Reply {
    /// The helper gave up, or nobody answered in time. `open` are the
    /// questions the service's copy still waits on.
    fn closed(&self, open: &[u64]) -> bool {
        match self {
            Reply::Local(answer) => answer.is_closed(),
            Reply::Service(id) => !open.contains(id),
        }
    }
}

struct Codes {
    lease: Option<boundary_codes::Lease>,
    pending: Option<(
        JoinHandle<()>,
        oneshot::Receiver<anyhow::Result<boundary_codes::Lease>>,
    )>,
    message: String,
}
impl Codes {
    fn clear(&mut self) {
        if let Some((task, _)) = self.pending.take() {
            task.abort();
        }
        self.lease = None;
        self.message.clear();
    }
}

struct Model {
    displays: Vec<boundary_platform::Display>,
    display: Option<u32>,
    screen_permission: bool,
    input_permission: bool,
    permission_check: Instant,
    network: Profile,
    network_error: Option<String>,
    code_service: String,
    codes: Codes,
    session: Option<Session>,
    connected: bool,
    control: bool,
    tools_offered: bool,
    tools: bool,
    activity: Vec<String>,
    invitation: String,
    status: String,
    error: bool,
    pending: Option<Pending>,
    approved_name: String,
    helper: Option<(String, String)>,
    // Unattended access.
    access_path: PathBuf,
    machine: String,
    key: Option<SecretKey>,
    access: Access,
    listener: Option<Listener>,
    /// Never use relays, from Preferences: no relay and no address
    /// directory for anything this computer shares.
    never_relay: bool,
    claim: Option<std::fs::File>,
    /// Every helper in unattended right now; up to the listener's limit.
    active: Vec<Active>,
    next_active: u64,
    ask: Option<Ask>,
    /// The questions the service's copy passed on and still waits on, those
    /// already put to the person, when they were last read, and when this
    /// app last said it is here to ask them.
    service_asks: Vec<u64>,
    service_asks_shown: Vec<u64>,
    service_asks_read: Option<Instant>,
    viewer_note_at: Option<Instant>,
    reachable: bool,
    /// Where a helper on a network that routes here can type to reach this
    /// computer, as well as its ID.
    addresses: Vec<String>,
    message: String,
    message_error: bool,
    autostart: bool,
    last_start: Option<Instant>,
    /// DeskVNC Support runs for this person and answers unattended
    /// connections, so this app does not: one answerer per computer, and
    /// the installed app, which the service backs, is the one that stays.
    /// Settings here are that app's settings too: both read one file.
    support_answers: bool,
    support_checked: Option<Instant>,
    /// When the settings file last changed as this app knows it, so a change
    /// DeskVNC Support made is read in.
    access_seen: Option<std::time::SystemTime>,
    /// What DeskVNC Support says is set up on this computer, from
    /// `--status-json`. `None` until asked, or with no copy installed.
    setup: Option<serde_json::Value>,
    setup_busy: bool,
    support_too_old: bool,
    /// Whether this helper can be shown what the person copies at all, and
    /// whether the person lets them see it now.
    clipboard_offered: bool,
    clipboard: bool,
    /// Helpers the copy at the sign in screen serves now, by key and name.
    login_sessions: Vec<(String, String)>,
    /// The last lines of what helpers ran as the system account there.
    system_commands: Vec<String>,
    sign_in_checked: Option<Instant>,
    password_notice_dismissed: bool,
    login_notice_dismissed: bool,
}

/// One line of the permission list, as Support draws it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PermissionRow {
    /// The field's name in [`Permissions`] as it travels to the window.
    key: &'static str,
    label: &'static str,
    detail: &'static str,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HelperSummary {
    id: String,
    /// What they may do now: their list within what the computer allows.
    summary: String,
}

/// The name a permission's field has in [`Permissions`].
fn permission_key(p: Permission) -> &'static str {
    match p {
        Permission::Control => "control",
        Permission::SecureDesktop => "secure_desktop",
        Permission::Elevated => "elevated",
        Permission::Tools => "tools",
        Permission::Clipboard => "clipboard",
        Permission::Sound => "sound",
        Permission::SystemTools => "system_tools",
    }
}

/// Whether the empty file `name` is in the data folder.
fn data_flag(name: &str) -> bool {
    boundary_provision::platform::data_dir().is_ok_and(|dir| dir.join(name).exists())
}
/// Leave the empty file `name` in the data folder.
fn set_data_flag(name: &str) {
    if let Ok(dir) = boundary_provision::platform::data_dir() {
        let _ = std::fs::write(dir.join(name), b"");
    }
}

/// When `path` last changed.
fn modified(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The copies of DeskVNC Support to ask about setup, the installed one,
/// then the one running, and only those that say in their file that they
/// know `--status-json` and `--set-up`. A copy is never run to find out:
/// one from before 0.37.1 opens as a second app when given a flag it does
/// not know.
///
/// The copy this DeskVNC carries is one of them, so every Support feature is
/// here with no Support installed. The newest goes first, and at the same
/// version the installed one: setting up with a newer copy than the
/// installed one updates the installed one, with its single prompt.
fn support_candidates() -> Vec<PathBuf> {
    use boundary_provision::instance;
    let mut copies: Vec<PathBuf> = instance::installed_support().into_iter().collect();
    if let Some(running) = instance::running_support() {
        if running.exe.is_file() && !copies.contains(&running.exe) {
            copies.push(running.exe);
        }
    }
    if let Some(bundled) = boundary_provision::sync::bundled_support() {
        if !copies.contains(&bundled) {
            copies.push(bundled);
        }
    }
    let mut known: Vec<(Vec<u64>, PathBuf)> = copies
        .into_iter()
        .filter_map(|exe| {
            let version = instance::support_version(&exe)?;
            Some((instance::version_key(&version), exe))
        })
        .collect();
    // Stable, so the installed copy stays ahead at the same version.
    known.sort_by(|a, b| b.0.cmp(&a.0));
    known.into_iter().map(|(_, exe)| exe).collect()
}

/// The copy of DeskVNC Support to start when none runs: an installed copy
/// at the version this DeskVNC carries (DeskVNC brought them up to it when
/// it started), else any installed copy, else the one DeskVNC carries. Only
/// ever one runs: a copy started while another runs leaves the newer (or
/// at the same version the installed) one running (instance.rs).
fn support_to_start() -> Option<PathBuf> {
    use boundary_provision::instance;
    let bundled = boundary_provision::sync::bundled_support();
    let wanted = bundled
        .as_deref()
        .and_then(instance::support_version)
        .map(|v| instance::version_key(&v));
    let installed: Vec<PathBuf> = instance::support_copies()
        .into_iter()
        .filter(|p| p.is_file())
        .collect();
    installed
        .iter()
        .find(|p| instance::support_version(p).map(|v| instance::version_key(&v)) >= wanted)
        .or(if bundled.is_some() {
            None
        } else {
            installed.first()
        })
        .cloned()
        .or(bundled)
}

/// An installed DeskVNC Support too old to be asked anything, and no newer
/// copy to ask instead: it has to be updated first.
fn support_too_old() -> bool {
    boundary_provision::instance::installed_support().is_some() && support_candidates().is_empty()
}

/// The copy to set up with: the installed one when it is new enough, else
/// a newer copy the person opened, which sets the service up with itself,
/// as its own button does.
fn support_exe() -> Option<PathBuf> {
    support_candidates().into_iter().next()
}

/// What `exe --status-json` says, if it knows the flag.
fn status_of(exe: &std::path::Path) -> Option<serde_json::Value> {
    let output = run_support(exe, &["--status-json"]).ok()?;
    let mut value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    if let Some(object) = value.as_object_mut() {
        object.insert("program".into(), exe.display().to_string().into());
    }
    Some(value)
}

/// Run DeskVNC Support with `args` and wait for it.
fn run_support(exe: &std::path::Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    boundary_provision::sync::command(exe, args).output()
}

/// What DeskVNC Support says is set up, or `None` without a copy.
fn read_setup() -> Option<serde_json::Value> {
    support_candidates().iter().find_map(|exe| status_of(exe))
}

/// What the window shows. Rebuilt from the model on every poll.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    displays: Vec<DisplayView>,
    display: Option<u32>,
    screen_permission: bool,
    input_permission: bool,
    status: String,
    error: bool,
    /// A session of ours is running: creating, waiting or connected.
    sharing: bool,
    connected: bool,
    invitation: Option<String>,
    code: Option<String>,
    code_busy: bool,
    codes_available: bool,
    code_message: String,
    code_service: String,
    pending: Option<PendingView>,
    clipboard_offered: bool,
    clipboard: bool,
    /// Why the desktop's remembered sharing permission leaves the
    /// clipboard out, with Share again offered beside it.
    clipboard_note: Option<&'static str>,
    sound_allowed: bool,
    sound_sending: bool,
    helper: Option<HelperView>,
    control: bool,
    tools_offered: bool,
    tools: bool,
    activity: Vec<String>,
    route: Option<String>,
    warning: Option<String>,
    network: Profile,
    network_label: String,
    network_error: Option<String>,
    unattended: UnattendedView,
}
#[derive(Serialize)]
struct DisplayView {
    id: u32,
    name: String,
}
#[derive(Serialize)]
struct PendingView {
    name: String,
    peer: String,
    tools: bool,
    /// The helper can take what the person copies, so the person is asked.
    clipboard: bool,
}
#[derive(Serialize)]
struct HelperView {
    name: String,
    peer: String,
    paired: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UnattendedView {
    enabled: bool,
    reachable: bool,
    machine_id: String,
    addresses: Vec<String>,
    autostart: bool,
    helpers: Vec<unattended::Helper>,
    helper_summaries: Vec<HelperSummary>,
    has_password: bool,
    min_password: usize,
    /// What this computer allows any helper.
    computer: Permissions,
    computer_summary: String,
    /// What the password allows, once chosen.
    password_permissions: Option<Permissions>,
    password_summary: String,
    /// The list's lines, so the window shows the same words as Support.
    permission_list: Vec<PermissionRow>,
    /// The line for running commands as the system account, shown on a
    /// helper's or the password's list once the service is installed.
    system_row: PermissionRow,
    /// Whether the service keeps answering helpers for this computer.
    keep_answering: bool,
    /// Which account helpers' commands and files run as.
    run_as: RunAs,
    support_answers: bool,
    support_installed: bool,
    /// The installed copy predates what Get help needs, and no newer copy
    /// runs: "Update DeskVNC Support".
    support_too_old: bool,
    /// DeskVNC brought the installed DeskVNC Support up to the copy it
    /// carries, or is doing so, or could not.
    support_sync: Option<SyncView>,
    setup: Option<serde_json::Value>,
    setup_busy: bool,
    message: String,
    error: bool,
    active: Vec<ActiveView>,
    sign_in_sessions: Vec<SignInSession>,
    system_commands: Vec<String>,
    /// The password predates the list of what it allows, and nobody chose.
    password_notice: bool,
    login_notice_dismissed: bool,
    ask: Option<PendingView>,
}
#[derive(Serialize)]
struct ActiveView {
    id: u64,
    name: String,
    control: bool,
    tools: bool,
    activity: Vec<String>,
}

fn keep(activity: &mut Vec<String>, line: String) {
    activity.push(line);
    let excess = activity.len().saturating_sub(ACTIVITY_LINES);
    activity.drain(..excess);
}

impl Model {
    fn new() -> Self {
        let (displays, status, error) = match boundary_platform::displays() {
            Ok(displays) => (displays, "Ready".to_string(), false),
            Err(error) => (vec![], format!("Could not list displays: {error:#}"), true),
        };
        let (network, network_error) = match boundary_provision::network::load() {
            Ok(profile) => (profile, None),
            Err(error) => (Profile::default(), Some(error.to_string())),
        };
        let mut model = Self {
            display: displays.first().map(|d| d.id),
            displays,
            screen_permission: boundary_platform::screen_permission(),
            input_permission: boundary_platform::input_permission(),
            permission_check: Instant::now(),
            network,
            network_error,
            code_service: String::new(),
            codes: Codes {
                lease: None,
                pending: None,
                message: String::new(),
            },
            session: None,
            connected: false,
            control: false,
            tools_offered: false,
            tools: false,
            activity: Vec::new(),
            invitation: String::new(),
            status,
            error,
            pending: None,
            approved_name: String::new(),
            helper: None,
            access_path: PathBuf::new(),
            machine: String::new(),
            key: None,
            access: Access::default(),
            addresses: Vec::new(),
            listener: None,
            never_relay: false,
            claim: None,
            active: Vec::new(),
            next_active: 0,
            ask: None,
            service_asks: Vec::new(),
            service_asks_shown: Vec::new(),
            service_asks_read: None,
            viewer_note_at: None,
            reachable: false,
            message: String::new(),
            message_error: false,
            autostart: autostart::enabled(AUTOSTART),
            last_start: None,
            support_answers: false,
            support_checked: None,
            access_seen: None,
            setup: None,
            setup_busy: false,
            support_too_old: false,
            clipboard_offered: false,
            clipboard: false,
            login_sessions: Vec::new(),
            system_commands: Vec::new(),
            sign_in_checked: None,
            password_notice_dismissed: data_flag(PASSWORD_NOTICE),
            login_notice_dismissed: data_flag(LOGIN_NOTICE),
        };
        // An entry left by another copy of DeskVNC starts this one now.
        if let Ok(exe) = std::env::current_exe() {
            let _ = autostart::repair(AUTOSTART, &exe);
        }
        match load_unattended() {
            Ok((path, key, access)) => {
                model.machine = unattended::machine_id(&key);
                model.access_seen = modified(&path);
                model.access_path = path;
                model.key = Some(key);
                model.access = access;
            }
            Err(error) => model.fail(format!("{error:#}")),
        }
        model
    }

    fn fail(&mut self, message: String) {
        self.message = message;
        self.message_error = true;
    }
    fn say(&mut self, message: impl Into<String>) {
        self.message = message.into();
        self.message_error = false;
    }

    // ---- attended ----

    /// Whether a code service can be used at all: the shared one, or the
    /// private one the person set. Private infrastructure never falls back
    /// to the shared service.
    fn codes_available(&self) -> bool {
        if self.code_service.trim().is_empty() {
            matches!(self.network, Profile::Automatic)
                && !boundary_codes::default_service().is_empty()
        } else {
            true
        }
    }
    fn publish_code(&mut self, ticket: String) {
        let client = match boundary_codes::Client::new(&self.code_service) {
            Ok(client) => client,
            Err(error) => {
                self.codes.message = error.to_string();
                return;
            }
        };
        let (send, reply) = oneshot::channel();
        self.codes.message.clear();
        let task = tokio::spawn(async move {
            let _ = send.send(client.register(ticket).await);
        });
        self.codes.pending = Some((task, reply));
    }
    fn share(&mut self) -> Result<(), String> {
        if self.session.is_some() {
            return Err("This computer is already being shared".into());
        }
        if let Some(error) = &self.network_error {
            return Err(error.clone());
        }
        if !self.screen_permission {
            return Err("Screen Recording permission is needed to share".into());
        }
        let id = self
            .display
            .filter(|id| self.displays.iter().any(|d| d.id == *id))
            .ok_or("No display found to share")?;
        self.error = false;
        self.status = "Creating your code".into();
        let options = self.relay_choice(self.network.options());
        self.session = Some(boundary_session::host(options, move || {
            boundary_platform::open(id)
        }));
        Ok(())
    }
    fn stop(&mut self) {
        self.codes.clear();
        if let Some(session) = self.session.take() {
            session.stop();
        }
        self.pending = None;
        self.connected = false;
        self.control = false;
        self.tools_offered = false;
        self.tools = false;
        self.clipboard_offered = false;
        self.clipboard = false;
        self.activity.clear();
        self.invitation.clear();
        self.helper = None;
        self.status = "Session ended".into();
        self.error = false;
    }
    fn answer(
        &mut self,
        decision: Approval,
        allow_tools: bool,
        allow_clipboard: bool,
    ) -> Result<(), String> {
        let pending = self
            .pending
            .take()
            .ok_or("Nobody is waiting for an answer")?;
        let allow = pending.tools && allow_tools && !matches!(decision, Approval::Deny);
        // As in DeskVNC Support: only when the helper can take it, the
        // person ticked it, and they let them in.
        let read = pending.clipboard && allow_clipboard && !matches!(decision, Approval::Deny);
        if let Some(session) = &self.session {
            // Set before the answer, so the grant the helper reads already
            // says it.
            session.set_tools(allow);
            session.set_clipboard_read(read);
        }
        self.tools_offered = pending.tools;
        self.tools = allow;
        self.clipboard_offered = pending.clipboard;
        self.clipboard = read;
        self.approved_name = pending.name;
        let _ = pending.answer.send(decision);
        Ok(())
    }
    fn pair(&mut self) -> Result<(), String> {
        let (name, peer) = self.helper.clone().ok_or("No helper is connected")?;
        if self.session.is_none() {
            return Err("No helper is connected".into());
        }
        self.access
            .trust(&peer, &name, true)
            .map_err(|e| format!("{e:#}"))?;
        // What they may do later starts as what they may do now.
        self.access.allow_tools(&peer, self.tools);
        self.access.allow_clipboard(&peer, self.clipboard);
        self.access.enabled = true;
        self.save()?;
        self.session
            .as_ref()
            .ok_or("No helper is connected")?
            .offer_pairing(
                self.machine.clone(),
                boundary_provision::platform::computer_name(),
            )
            .map_err(|e| format!("{e:#}"))?;
        self.start_listener();
        self.say(format!(
            "{name} can now connect to this computer any time. Remove them under Unattended access to stop it"
        ));
        Ok(())
    }

    // ---- unattended ----

    fn save(&mut self) -> Result<(), String> {
        self.access.save(&self.access_path).map_err(|error| {
            let message = format!("{error:#}");
            self.fail(message.clone());
            message
        })?;
        self.access_seen = modified(&self.access_path);
        Ok(())
    }
    /// Read the settings again when DeskVNC Support changed them.
    fn reload_if_changed(&mut self) {
        let now = modified(&self.access_path);
        if now.is_none() || now == self.access_seen {
            return;
        }
        if let Ok(access) = Access::load(&self.access_path) {
            self.access_seen = now;
            let was = self.access.enabled;
            self.access = access;
            if was && !self.access.enabled {
                self.halt();
            }
        }
    }
    /// What the copy at the sign in screen serves and did, read from the
    /// files it writes, as DeskVNC Support reads them: helpers still in a
    /// session from before the person signed in or unlocked, commands run
    /// as the system account, and helpers it paired after the password,
    /// which are saved here when Support is not running to save them.
    fn read_sign_in_screen(&mut self) {
        use boundary_provision::handover;
        if self
            .sign_in_checked
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.sign_in_checked = Some(Instant::now());
        let Ok(dir) = boundary_provision::platform::data_dir() else {
            return;
        };
        let events = std::fs::read_to_string(dir.join(handover::EVENTS)).unwrap_or_default();
        // Only while that copy holds the ID: otherwise it serves nobody.
        self.login_sessions = if self.listener.is_none() {
            handover::serving(&events)
        } else {
            Vec::new()
        };
        if !self.support_answers {
            let merged_path = dir.join(PAIRINGS_MERGED);
            let merged = std::fs::read_to_string(&merged_path)
                .ok()
                .and_then(|t| t.trim().parse().ok())
                .unwrap_or(0u64);
            let pairings = handover::paired_since(&events, merged);
            if let Some(last) = pairings.iter().map(|p| p.0).max() {
                for (_, peer, name, permissions) in &pairings {
                    let Ok(permissions) = serde_json::from_str::<Permissions>(permissions) else {
                        continue;
                    };
                    if self.access.pair(peer, name, permissions, true).is_ok() {
                        self.say(format!(
                            "{name} used the password at the sign in screen and is now paired"
                        ));
                    }
                }
                if self.save().is_ok() {
                    let _ = std::fs::write(&merged_path, last.to_string());
                }
            }
        }
        let commands =
            std::fs::read_to_string(dir.join(handover::SYSTEM_COMMANDS_LOG)).unwrap_or_default();
        let lines: Vec<&str> = commands.lines().collect();
        self.system_commands = lines[lines.len().saturating_sub(ACTIVITY_LINES)..]
            .iter()
            .map(|line| {
                line.split_once(' ')
                    .map_or(*line, |(_, rest)| rest)
                    .to_string()
            })
            .collect();
    }
    /// Questions about helpers who are not paired, which the copy DeskVNC
    /// Support's service runs passed on, as it has no window to ask in.
    /// This app asks them while it runs, before Support's app in the tray,
    /// and says so in a note that app reads, so only one window asks. True
    /// when one is to be put to the person now.
    fn read_service_asks(&mut self) -> bool {
        use boundary_provision::handover;
        let Ok(dir) = boundary_provision::platform::data_dir() else {
            return false;
        };
        if self
            .viewer_note_at
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.viewer_note_at = Some(Instant::now());
            let _ = std::fs::write(
                dir.join(handover::VIEWER_ASKS),
                handover::now_ms().to_string(),
            );
        }
        if self
            .service_asks_read
            .is_some_and(|at| at.elapsed() < Duration::from_millis(300))
        {
            return false;
        }
        self.service_asks_read = Some(Instant::now());
        // While this app listens itself, that copy is not answering.
        let events = if self.listener.is_none() {
            std::fs::read_to_string(dir.join(handover::EVENTS)).unwrap_or_default()
        } else {
            String::new()
        };
        let now = handover::now_ms() / 1000;
        // A copy that ended without saying so left its questions open; the
        // helper has long been turned away by then.
        let limit = unattended::ASK_TIMEOUT.as_secs() + 5;
        let open: Vec<_> = handover::asking(&events)
            .into_iter()
            .filter(|a| now.saturating_sub(a.at) < limit)
            .collect();
        self.service_asks = open.iter().map(|a| a.id).collect();
        if self.ask.is_some() {
            return false;
        }
        let Some(next) = open
            .into_iter()
            .find(|a| !self.service_asks_shown.contains(&a.id))
        else {
            return false;
        };
        self.service_asks_shown.push(next.id);
        let excess = self.service_asks_shown.len().saturating_sub(32);
        self.service_asks_shown.drain(..excess);
        self.ask = Some(Ask {
            name: next.name,
            peer: next.peer,
            tools: next.tools,
            answer: Reply::Service(next.id),
        });
        true
    }
    /// Look, every few seconds, whether DeskVNC Support runs for this
    /// person, and step aside for it.
    fn watch_support(&mut self) {
        if self
            .support_checked
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.support_checked = Some(Instant::now());
        let answers = boundary_provision::instance::running_support().is_some();
        if answers == self.support_answers {
            return;
        }
        self.support_answers = answers;
        if answers {
            if self.listener.is_some() {
                self.halt();
            }
            self.say("DeskVNC Support is running and answers unattended connections for this computer. What you change here changes it too");
        } else {
            // It quit: this app answers again on the next poll.
            self.last_start = None;
        }
    }
    fn start_listener(&mut self) {
        let Some(key) = self.key.clone() else { return };
        if self.listener.is_some() {
            return;
        }
        if self.support_answers {
            return;
        }
        self.last_start = Some(Instant::now());
        match boundary_provision::platform::claim_unattended() {
            Ok(Some(claim)) => self.claim = Some(claim),
            Ok(None) => {
                self.fail("DeskVNC Support on this computer is already answering unattended connections. DeskVNC takes over when it quits".into());
                return;
            }
            Err(error) => {
                self.fail(format!("{error:#}"));
                return;
            }
        }
        self.listener = Some(unattended::listen(
            self.relay_choice(boundary_session::HostOptions::default()),
            key,
            self.access_path.clone(),
            // The primary display, found when a helper arrives: nobody is
            // there to pick another, and a sleeping screen lists none now.
            boundary_platform::open_primary,
        ));
        self.say("Starting unattended access");
    }
    /// `options` with relays, and so the directory, off when the person
    /// chose Never use relays.
    fn relay_choice(
        &self,
        mut options: boundary_session::HostOptions,
    ) -> boundary_session::HostOptions {
        if self.never_relay {
            options.relay = false;
            options.relay_url = None;
        }
        options
    }
    /// Never use relays changed. A listener already running is started
    /// again, so it stops or starts publishing this computer's address.
    /// An invitation already shown keeps what it was made with.
    pub(crate) fn set_never_relay(&mut self, on: bool) {
        if self.never_relay == on {
            return;
        }
        self.never_relay = on;
        if self.listener.is_some() {
            self.halt();
            self.start_listener();
        }
    }
    fn halt(&mut self) {
        self.listener = None;
        self.claim = None;
        self.active.clear();
        // Dropping the answer turns the helper away.
        self.ask = None;
        self.reachable = false;
        self.addresses.clear();
    }
    fn set_unattended(&mut self, enabled: bool) -> Result<(), String> {
        self.access.enabled = enabled;
        self.save()?;
        if enabled {
            self.start_listener();
        } else {
            self.halt();
            self.say("Unattended access is off. Nobody can connect without your approval");
        }
        Ok(())
    }

    // ---- polling ----

    /// Drain everything. `true` when the window should come forward: a
    /// helper is asking to be let in, or came in unattended.
    fn poll(&mut self) -> bool {
        let mut raise = false;
        self.watch_support();
        self.reload_if_changed();
        self.read_sign_in_screen();
        if self.permission_check.elapsed() > Duration::from_secs(1) {
            self.screen_permission = boundary_platform::screen_permission();
            self.input_permission = boundary_platform::input_permission();
            self.permission_check = Instant::now();
        }
        if let Some((_, reply)) = self.codes.pending.as_mut() {
            match reply.try_recv() {
                Ok(result) => {
                    self.codes.pending = None;
                    match result {
                        Ok(lease) => self.codes.lease = Some(lease),
                        Err(error) => self.codes.message = error.to_string(),
                    }
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.codes.pending = None;
                    self.codes.message = "Code request stopped".into();
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        let mut finished = None;
        let mut invitation = None;
        if let Some(session) = self.session.as_mut() {
            while let Ok(event) = session.events.try_recv() {
                match event {
                    Event::Status(status) => {
                        self.status = status;
                        self.error = false;
                    }
                    Event::Invitation(ticket) => invitation = Some(ticket),
                    Event::Approval {
                        name,
                        peer,
                        tools,
                        clipboard,
                        answer,
                    } => {
                        self.pending = Some(Pending {
                            name,
                            peer,
                            tools,
                            clipboard,
                            answer,
                        });
                        raise = true;
                    }
                    Event::Connected { peer, control, .. } => {
                        self.codes.clear();
                        self.pending = None;
                        self.connected = true;
                        self.control = control;
                        self.invitation.clear();
                        self.status = format!("Connected to {}", &peer[..16.min(peer.len())]);
                        self.helper = Some((self.approved_name.clone(), peer));
                    }
                    Event::Control(control) => self.control = control,
                    // On the helper's side only.
                    Event::Tools(_)
                    | Event::Paired { .. }
                    | Event::ClipboardRights(_)
                    | Event::ClipboardText(_)
                    | Event::Displays(_)
                    | Event::Notice(_) => {}
                    Event::Activity(line) => keep(&mut self.activity, line),
                    Event::Finished(result) => finished = Some(result),
                }
            }
        }
        if let Some(ticket) = invitation {
            // With a code service the invitation becomes a short code on its
            // own, so the code is simply there.
            let codes = self.codes_available();
            if codes {
                self.publish_code(ticket.clone());
            }
            self.invitation = ticket;
            self.status = if codes {
                "Waiting for your helper. The code expires in 10 minutes".into()
            } else {
                "Waiting for your helper. The invitation expires in 10 minutes".into()
            };
        }
        if self.pending.as_ref().is_some_and(|p| p.answer.is_closed()) {
            self.pending = None;
        }
        if let Some(result) = finished {
            self.stop();
            if let Err(error) = result {
                self.status = format!("{error:#}");
                self.error = true;
            }
        }
        raise |= self.poll_unattended();
        raise
    }

    fn poll_unattended(&mut self) -> bool {
        let mut arrived = false;
        let mut finished = None;
        if let Some(listener) = self.listener.as_mut() {
            while let Ok(notice) = listener.notices.try_recv() {
                match notice {
                    Notice::Ready { address, .. } => {
                        self.reachable = true;
                        self.addresses = boundary_session::direct::typed_addresses(&address);
                        self.message =
                            "Unattended access is on. Paired helpers can connect any time".into();
                        self.message_error = false;
                    }
                    Notice::Status(status) => {
                        self.message = status;
                        self.message_error = false;
                    }
                    Notice::Connected {
                        name,
                        control,
                        session,
                        ..
                    } => {
                        // A helper the person just chose to pair was saved
                        // before it was let in; show the list as it now is.
                        if let Ok(access) = Access::load(&self.access_path) {
                            self.access = access;
                        }
                        self.next_active += 1;
                        self.active.push(Active {
                            id: self.next_active,
                            name,
                            control,
                            tools: session.tools_allowed(),
                            activity: Vec::new(),
                            session,
                        });
                        arrived = true;
                    }
                    Notice::Ask {
                        name,
                        peer,
                        tools,
                        answer,
                        ..
                    } => {
                        self.ask = Some(Ask {
                            name,
                            peer,
                            tools,
                            answer: Reply::Local(answer),
                        });
                        arrived = true;
                    }
                    Notice::Refused { name, reason, .. } => {
                        self.message = format!("Turned away {name}: {reason}");
                        self.message_error = false;
                    }
                    // A helper who used the password is paired now, and was
                    // saved before this: show the list as it is.
                    Notice::Paired { name, .. } => {
                        if let Ok(access) = Access::load(&self.access_path) {
                            self.access = access;
                        }
                        self.message = format!("{name} is now paired with this computer");
                        self.message_error = false;
                    }
                    Notice::Finished(result) => finished = Some(result),
                }
            }
        }
        if self.read_service_asks() {
            arrived = true;
        }
        if self
            .ask
            .as_ref()
            .is_some_and(|ask| ask.answer.closed(&self.service_asks))
        {
            // The helper gave up, or nobody answered in time.
            self.ask = None;
        }
        self.active.retain_mut(|active| loop {
            match active.session.events.try_recv() {
                Ok(Event::Control(control)) => active.control = control,
                Ok(Event::Activity(line)) => keep(&mut active.activity, line),
                Ok(Event::Finished(_)) | Err(mpsc::error::TryRecvError::Disconnected) => {
                    break false;
                }
                Ok(_) => {}
                Err(mpsc::error::TryRecvError::Empty) => break true,
            }
        });
        if let Some(result) = finished {
            self.halt();
            if let Err(error) = result {
                self.fail(format!("Unattended access stopped: {error:#}"));
            }
        }
        if self.access.enabled
            && self.listener.is_none()
            && self.last_start.is_none_or(|t| t.elapsed() > RETRY)
        {
            self.start_listener();
        }
        arrived
    }

    fn view(&self) -> View {
        let connectivity = self
            .session
            .as_ref()
            .map(|s| s.connectivity.borrow().clone())
            .unwrap_or_default();
        let route = connectivity.route.filter(|_| self.connected).map(|route| {
            let label = match route {
                boundary_session::Route::Direct => "Direct connection",
                boundary_session::Route::Relay => "Relayed connection",
                boundary_session::Route::Unknown => "Checking connection path",
            };
            match connectivity.rtt {
                Some(rtt) => format!("{label}, round trip {} ms", rtt.as_millis()),
                None => label.to_string(),
            }
        });
        View {
            displays: self
                .displays
                .iter()
                .map(|d| DisplayView {
                    id: d.id,
                    name: d.name.clone(),
                })
                .collect(),
            display: self.display,
            screen_permission: self.screen_permission,
            input_permission: self.input_permission,
            status: self.status.clone(),
            error: self.error,
            sharing: self.session.is_some(),
            connected: self.connected,
            invitation: Some(self.invitation.clone()).filter(|i| !i.is_empty()),
            code: self.codes.lease.as_ref().map(|lease| lease.display()),
            code_busy: self.codes.pending.is_some(),
            codes_available: self.codes_available(),
            code_message: self.codes.message.clone(),
            code_service: self.code_service.clone(),
            pending: self.pending.as_ref().map(|p| PendingView {
                name: p.name.clone(),
                peer: p.peer.clone(),
                tools: p.tools,
                clipboard: p.clipboard,
            }),
            clipboard_offered: self.clipboard_offered,
            clipboard: self.clipboard,
            clipboard_note: boundary_platform::clipboard_left_out()
                .filter(|_| self.clipboard_offered),
            sound_allowed: self.session.as_ref().is_some_and(|s| s.sound_allowed()),
            sound_sending: self
                .session
                .as_ref()
                .is_some_and(|s| *s.sound_sending().borrow()),
            helper: self.helper.as_ref().map(|(name, peer)| HelperView {
                name: name.clone(),
                peer: peer.clone(),
                paired: self.access.helpers.iter().any(|h| &h.id == peer),
            }),
            control: self.control,
            tools_offered: self.tools_offered,
            tools: self.tools,
            activity: self.activity.clone(),
            route,
            warning: connectivity.warning,
            network: self.network.clone(),
            network_label: self.network.label(),
            network_error: self.network_error.clone(),
            unattended: UnattendedView {
                enabled: self.access.enabled,
                reachable: self.reachable,
                machine_id: self.machine.clone(),
                addresses: self.addresses.clone(),
                autostart: self.autostart,
                helpers: self.access.helpers.clone(),
                helper_summaries: self
                    .access
                    .helpers
                    .iter()
                    .map(|h| {
                        let mut p = h.permissions().and(self.access.computer);
                        p.system_tools = h.system_tools;
                        HelperSummary {
                            id: h.id.clone(),
                            summary: p.summary(),
                        }
                    })
                    .collect(),
                has_password: self.access.has_password(),
                min_password: MIN_PASSWORD,
                computer: self.access.computer,
                computer_summary: self.access.computer.summary(),
                password_permissions: self.access.password_permissions,
                password_summary: if !self.access.has_password() {
                    "No password is set.".into()
                } else if self.access.password_chosen() {
                    format!(
                        "Set. A helper using it may: {}",
                        self.access
                            .password_grants()
                            .and(self.access.computer)
                            .summary()
                    )
                } else {
                    "Set. A helper using it may view and control.".into()
                },
                permission_list: Permission::ALL
                    .iter()
                    .filter(|p| **p != Permission::SystemTools)
                    .map(|p| PermissionRow {
                        key: permission_key(*p),
                        label: p.label(),
                        detail: p.detail(),
                    })
                    .collect(),
                system_row: PermissionRow {
                    key: permission_key(Permission::SystemTools),
                    label: Permission::SystemTools.label(),
                    detail: Permission::SystemTools.detail(),
                },
                keep_answering: self.access.keep_answering,
                run_as: self.access.run_as,
                support_answers: self.support_answers,
                // DeskVNC carries a copy, so Support is always there to set
                // up with, installed or not.
                support_installed: boundary_provision::instance::installed_support().is_some()
                    || boundary_provision::sync::bundled_support().is_some(),
                support_too_old: self.support_too_old,
                support_sync: sync_view(),
                setup: self.setup.clone(),
                setup_busy: self.setup_busy,

                message: self.message.clone(),
                error: self.message_error,
                active: self
                    .active
                    .iter()
                    .map(|a| ActiveView {
                        id: a.id,
                        name: a.name.clone(),
                        control: a.control,
                        tools: a.tools,
                        activity: a.activity.clone(),
                    })
                    .collect(),
                sign_in_sessions: self
                    .login_sessions
                    .iter()
                    .map(|(peer, name)| SignInSession {
                        peer: peer.clone(),
                        name: name.clone(),
                    })
                    .collect(),
                system_commands: self.system_commands.clone(),
                password_notice: self.access.has_password()
                    && !self.access.password_chosen()
                    && !self.password_notice_dismissed,
                login_notice_dismissed: self.login_notice_dismissed,
                ask: self.ask.as_ref().map(|a| PendingView {
                    name: a.name.clone(),
                    peer: a.peer.clone(),
                    tools: a.tools,
                    clipboard: false,
                }),
            },
        }
    }
}

fn load_unattended() -> anyhow::Result<(PathBuf, SecretKey, Access)> {
    use anyhow::Context;
    let dir = boundary_provision::platform::data_dir()?;
    let key = unattended::load_or_create_key(&dir.join("machine.key"))
        .context("Cannot load this computer's identity")?;
    let path = dir.join("access.json");
    let access = Access::load(&path)?;
    Ok((path, key, access))
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

impl Support {
    /// Poll, send the view if it changed, and bring the window forward when
    /// someone needs an answer.
    fn refresh(&self, app: &AppHandle) {
        let (raise, view) = {
            let mut model = self.model.lock();
            let raise = model.poll();
            (raise, model.view())
        };
        if raise {
            show_main(app);
        }
        let Ok(value) = serde_json::to_value(&view) else {
            return;
        };
        let mut sent = self.sent.lock();
        if *sent != value {
            let _ = app.emit(SUPPORT_EVENT, &value);
            *sent = value;
        }
    }
    /// Act on the model, then refresh at once.
    fn act<T>(
        &self,
        app: &AppHandle,
        action: impl FnOnce(&mut Model) -> Result<T, String>,
    ) -> Result<T, String> {
        let result = action(&mut self.model.lock());
        self.refresh(app);
        result
    }
}

/// Make the model and start polling. Unattended access, if the person
/// switched it on, starts on the first poll.
pub fn install(app: &AppHandle) {
    // Sessions Get help hosts can send sound, once a helper unmutes it.
    #[cfg(any(windows, target_os = "macos"))]
    boundary_audio::install_capture();

    let mut model = Model::new();
    model.never_relay = super::boundary::never_relay(app);
    let support = Arc::new(Support {
        model: Mutex::new(model),
        sent: Mutex::new(serde_json::Value::Null),
    });
    app.manage(support.clone());
    // Installing or updating DeskVNC brings DeskVNC Support along: the
    // installed copies are brought up to the one DeskVNC carries as it
    // starts, the first start after its installer too.
    std::thread::spawn(sync_support);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            support.refresh(&app);
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    });
}

/// Never use relays was switched, for what this computer shares.
pub(crate) fn set_never_relay(app: &AppHandle, on: bool) {
    if let Some(support) = app.try_state::<Arc<Support>>() {
        support
            .act(app, |m| {
                m.set_never_relay(on);
                Ok(())
            })
            .ok();
    }
}

type Shared<'a> = State<'a, Arc<Support>>;

#[tauri::command]
pub async fn support_state(support: Shared<'_>) -> Result<View, String> {
    Ok(support.model.lock().view())
}
#[tauri::command]
pub async fn support_refresh_displays(app: AppHandle, support: Shared<'_>) -> Result<(), String> {
    support.act(&app, |m| {
        let displays = boundary_platform::displays().map_err(|e| format!("{e:#}"))?;
        if !m
            .display
            .is_some_and(|id| displays.iter().any(|d| d.id == id))
        {
            m.display = displays.first().map(|d| d.id);
        }
        m.displays = displays;
        Ok(())
    })
}
#[tauri::command]
pub async fn support_set_display(
    app: AppHandle,
    support: Shared<'_>,
    id: u32,
) -> Result<(), String> {
    support.act(&app, |m| {
        if !m.displays.iter().any(|d| d.id == id) {
            return Err("That display is no longer connected".into());
        }
        m.display = Some(id);
        Ok(())
    })
}
#[tauri::command]
pub async fn support_set_code_service(
    app: AppHandle,
    support: Shared<'_>,
    url: String,
) -> Result<(), String> {
    support.act(&app, |m| {
        if m.codes.lease.is_some() || m.codes.pending.is_some() {
            return Err("Change the code service when no code is showing".into());
        }
        if !url.trim().is_empty() {
            boundary_codes::Client::new(url.trim()).map_err(|e| e.to_string())?;
        }
        m.code_service = url.trim().to_string();
        Ok(())
    })
}
#[tauri::command]
pub async fn support_share(app: AppHandle, support: Shared<'_>) -> Result<(), String> {
    support.act(&app, Model::share)
}
#[tauri::command]
pub async fn support_stop(app: AppHandle, support: Shared<'_>) -> Result<(), String> {
    support.act(&app, |m| {
        m.stop();
        Ok(())
    })
}
/// Show the full invitation instead of waiting for, or showing, a code.
#[tauri::command]
pub async fn support_full_invitation(app: AppHandle, support: Shared<'_>) -> Result<(), String> {
    support.act(&app, |m| {
        m.codes.clear();
        Ok(())
    })
}
#[tauri::command]
pub async fn support_answer(
    app: AppHandle,
    support: Shared<'_>,
    decision: String,
    allow_tools: bool,
    allow_clipboard: Option<bool>,
) -> Result<(), String> {
    let decision = match decision.as_str() {
        "control" => Approval::Control,
        "view" => Approval::View,
        "deny" => Approval::Deny,
        _ => return Err("Unknown answer".into()),
    };
    support.act(&app, |m| {
        if matches!(decision, Approval::Control) && !m.input_permission {
            return Err(
                "Accessibility permission is needed for control. You can allow viewing now".into(),
            );
        }
        m.answer(decision, allow_tools, allow_clipboard.unwrap_or(false))
    })
}
/// Let the connected helper see what the person copies, or stop it. A
/// paired helper keeps the choice for next time, as in DeskVNC Support.
#[tauri::command]
pub async fn support_set_clipboard(
    app: AppHandle,
    support: Shared<'_>,
    allowed: bool,
) -> Result<(), String> {
    support.act(&app, |m| {
        if !m.clipboard_offered {
            return Err("This helper cannot take what you copy".into());
        }
        let session = m.session.as_ref().ok_or("No helper is connected")?;
        session.set_clipboard_read(allowed);
        m.clipboard = allowed;
        let paired = match m.helper.clone() {
            Some((_, peer)) => m.access.allow_clipboard(&peer, allowed),
            None => false,
        };
        if paired {
            m.save()?;
        }
        Ok(())
    })
}
/// Let the connected helper hear this computer when they unmute it.
#[tauri::command]
pub async fn support_set_sound(
    app: AppHandle,
    support: Shared<'_>,
    allowed: bool,
) -> Result<(), String> {
    support.act(&app, |m| {
        m.session
            .as_ref()
            .ok_or("No helper is connected")?
            .set_sound_allowed(allowed);
        Ok(())
    })
}
/// End this session, forget the permission the desktop remembered, and
/// share again, so the desktop asks once more with its clipboard switch.
#[tauri::command]
pub async fn support_share_again(app: AppHandle, support: Shared<'_>) -> Result<(), String> {
    support.act(&app, |m| {
        boundary_platform::forget_screen_grant();
        m.stop();
        m.share()?;
        m.say("Sharing again. Give your helper the new code. When your desktop asks which screen to share, leave Allow Clipboard Access on");
        Ok(())
    })
}
/// Ask the copy at the sign in screen to end a helper's session.
#[tauri::command]
pub async fn support_end_sign_in_session(
    app: AppHandle,
    support: Shared<'_>,
    peer: String,
) -> Result<(), String> {
    use boundary_provision::handover;
    let dir = boundary_provision::platform::data_dir().map_err(|e| format!("{e:#}"))?;
    std::fs::write(
        dir.join(handover::END),
        format!("{} {peer}", handover::now_ms()),
    )
    .map_err(|e| e.to_string())?;
    support.act(&app, |m| {
        m.say("Ending their session");
        Ok(())
    })
}
/// Answered a notice: "password" or "login".
#[tauri::command]
pub async fn support_dismiss_notice(
    app: AppHandle,
    support: Shared<'_>,
    which: String,
) -> Result<(), String> {
    support.act(&app, |m| {
        match which.as_str() {
            "password" => {
                set_data_flag(PASSWORD_NOTICE);
                m.password_notice_dismissed = true;
            }
            "login" => {
                set_data_flag(LOGIN_NOTICE);
                m.login_notice_dismissed = true;
            }
            _ => return Err("Unknown notice".into()),
        }
        Ok(())
    })
}

#[tauri::command]
pub async fn support_set_control(
    app: AppHandle,
    support: Shared<'_>,
    allowed: bool,
) -> Result<(), String> {
    support.act(&app, |m| {
        let session = m.session.as_ref().ok_or("No helper is connected")?;
        if allowed && !m.input_permission {
            return Err("Control needs Accessibility permission".into());
        }
        session.set_control(allowed);
        m.control = allowed;
        Ok(())
    })
}
#[tauri::command]
pub async fn support_set_tools(
    app: AppHandle,
    support: Shared<'_>,
    allowed: bool,
) -> Result<(), String> {
    support.act(&app, |m| {
        if !m.tools_offered {
            return Err("This helper sends no commands".into());
        }
        let session = m.session.as_ref().ok_or("No helper is connected")?;
        session.set_tools(allowed);
        m.tools = allowed;
        Ok(())
    })
}
#[tauri::command]
pub async fn support_pair(app: AppHandle, support: Shared<'_>) -> Result<(), String> {
    support.act(&app, Model::pair)
}
#[tauri::command]
pub async fn support_set_unattended(
    app: AppHandle,
    support: Shared<'_>,
    enabled: bool,
) -> Result<(), String> {
    support.act(&app, |m| m.set_unattended(enabled))
}
/// Whether Windows Firewall lets helpers reach this computer by address.
/// Null off Windows, where there is nothing to allow.
#[tauri::command]
pub async fn support_direct_allowed() -> Result<Option<bool>, String> {
    Ok(boundary_provision::platform::direct_inbound_allowed().await)
}
/// Ask Windows, with one administrator prompt, to let helpers in by address.
#[tauri::command]
pub async fn support_allow_direct() -> Result<(), String> {
    boundary_provision::platform::allow_direct_inbound(boundary_session::direct::PORT)
        .await
        .map_err(|e| format!("{e:#}"))
}
#[tauri::command]
pub async fn support_set_helper(
    app: AppHandle,
    support: Shared<'_>,
    id: String,
    control: bool,
    tools: bool,
) -> Result<(), String> {
    support.act(&app, |m| {
        let helper = m
            .access
            .helpers
            .iter_mut()
            .find(|h| h.id == id)
            .ok_or("That helper is no longer paired")?;
        helper.control = control;
        helper.tools = tools;
        m.save()
    })
}
#[tauri::command]
pub async fn support_remove_helper(
    app: AppHandle,
    support: Shared<'_>,
    id: String,
) -> Result<(), String> {
    support.act(&app, |m| {
        let name = m
            .access
            .helpers
            .iter()
            .find(|h| h.id == id)
            .map(|h| h.name.clone())
            .ok_or("That helper is no longer paired")?;
        m.access.forget(&id);
        m.save()?;
        m.say(format!("{name} can no longer connect unattended"));
        Ok(())
    })
}
#[tauri::command]
pub async fn support_set_password(
    app: AppHandle,
    support: Shared<'_>,
    password: Option<String>,
) -> Result<(), String> {
    // Argon2 takes a moment, so it runs off the runtime's worker.
    let mut access = support.model.lock().access.clone();
    let removing = password.is_none();
    access = tokio::task::spawn_blocking(move || {
        access.set_password(password.as_deref()).map(|()| access)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))?;
    support.act(&app, |m| {
        m.access = access;
        m.save()?;
        m.say(if removing {
            "Unattended password removed"
        } else {
            "Unattended password set"
        });
        Ok(())
    })
}
#[tauri::command]
pub async fn support_set_autostart(
    app: AppHandle,
    support: Shared<'_>,
    enabled: bool,
) -> Result<(), String> {
    support.act(&app, |m| {
        autostart::set(AUTOSTART, enabled).map_err(|e| format!("{e:#}"))?;
        m.autostart = enabled;
        Ok(())
    })
}
/// What this computer allows any helper. Running commands as the system
/// account is an administrator's choice and is never changed here.
#[tauri::command]
pub async fn support_set_computer_permissions(
    app: AppHandle,
    support: Shared<'_>,
    permissions: Permissions,
) -> Result<(), String> {
    support.act(&app, |m| {
        let mut p = permissions;
        p.system_tools = m.access.computer.system_tools;
        m.access.computer = p;
        m.save()?;
        m.say("This computer now allows what you ticked");
        Ok(())
    })
}
/// Whether the service keeps answering helpers for this computer, and which
/// account helpers' commands and files run as, as DeskVNC Support's
/// Unattended access card sets them. Full administrator rights also need
/// Set up, which DeskVNC Support's `--set-up` reads from these settings.
#[tauri::command]
pub async fn support_set_service_choices(
    app: AppHandle,
    support: Shared<'_>,
    keep_answering: bool,
    run_as: RunAs,
) -> Result<(), String> {
    support.act(&app, |m| {
        m.access.keep_answering = keep_answering;
        m.access.run_as = run_as;
        m.save()
    })
}
/// Everything one paired helper may do, within what the computer allows.
#[tauri::command]
pub async fn support_set_helper_permissions(
    app: AppHandle,
    support: Shared<'_>,
    id: String,
    permissions: Permissions,
) -> Result<(), String> {
    support.act(&app, |m| {
        let helper = m
            .access
            .helpers
            .iter()
            .find(|h| h.id == id)
            .ok_or("That helper is no longer paired")?;
        let mut p = permissions;
        p.system_tools = helper.system_tools;
        m.access.set_helper(&id, p);
        m.save()
    })
}
/// What a helper using the password may do. Choosing it also pairs them
/// when they connect, as in DeskVNC Support.
#[tauri::command]
pub async fn support_set_password_permissions(
    app: AppHandle,
    support: Shared<'_>,
    permissions: Permissions,
) -> Result<(), String> {
    support.act(&app, |m| {
        if !m.access.has_password() {
            return Err("Set a password first".into());
        }
        let mut p = permissions;
        p.system_tools = m
            .access
            .password_permissions
            .is_some_and(|old| old.system_tools);
        m.access.password_permissions = Some(p);
        m.save()?;
        m.say("The password now allows what you ticked");
        Ok(())
    })
}
/// Ask DeskVNC Support what is set up on this computer.
#[tauri::command]
pub async fn support_setup_status(app: AppHandle, support: Shared<'_>) -> Result<(), String> {
    let (setup, too_old) = tokio::task::spawn_blocking(|| (read_setup(), support_too_old()))
        .await
        .map_err(|e| e.to_string())?;
    support.act(&app, |m| {
        m.setup = setup;
        m.support_too_old = too_old;
        Ok(())
    })
}
/// Set up everything that is missing, through DeskVNC Support, with one
/// administrator prompt, by the same rules as its own button. `system`
/// ("password" or a helper's key) with `on` also changes who may run
/// commands as the system account, as the question after Select all asks.
#[tauri::command]
pub async fn support_set_up(
    app: AppHandle,
    support: Shared<'_>,
    system: Option<String>,
    on: Option<bool>,
) -> Result<(), String> {
    let system_args: Vec<String> = match (system, on) {
        (Some(who), Some(on)) => {
            // Only "password" or a helper's hex key reaches the command line.
            if who != "password" && !who.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("That helper is not paired".into());
            }
            vec![
                "--system-commands".into(),
                who,
                if on { "on" } else { "off" }.into(),
            ]
        }
        _ => Vec::new(),
    };
    let exe = support_exe().ok_or(if support_too_old() {
        "The DeskVNC Support installed here is older than this DeskVNC. Get the new DeskVNC Support, open it and click Set up everything that is missing"
    } else {
        "DeskVNC Support is not installed on this computer. Install it to start before sign in and at the lock screen"
    })?;

    support.act(&app, |m| {
        m.setup_busy = true;
        m.say("Your system asks once for an administrator");
        Ok(())
    })?;
    let (result, setup) = tokio::task::spawn_blocking(move || {
        let mut args = vec!["--set-up"];
        args.extend(system_args.iter().map(String::as_str));
        let result = run_support(&exe, &args);
        // Setting up with the copy DeskVNC carries updated what needed an
        // administrator: say so in the line about it.
        if sync_view().is_some_and(|s| s.needs_admin || s.failed) {
            sync_support();
        }
        (result, read_setup())
    })
    .await
    .map_err(|e| e.to_string())?;
    support.act(&app, |m| {
        m.setup_busy = false;
        m.setup = setup;
        match result {
            Ok(output) if output.status.success() => {
                m.say("Set up. Nothing asks for an administrator again, after a restart too");
                Ok(())
            }
            Ok(output) => {
                let why = String::from_utf8_lossy(&output.stderr).trim().to_string();
                let why = if why.is_empty() {
                    "It was cancelled, or did not finish".to_string()
                } else {
                    why
                };
                m.fail(why.clone());
                Err(why)
            }
            Err(error) => {
                m.fail(error.to_string());
                Err(error.to_string())
            }
        }
    })
}
/// Bring DeskVNC Support forward on its Permissions page, starting the
/// installed copy if it is not running.
#[tauri::command]
pub async fn support_open_support() -> Result<(), String> {
    use boundary_provision::instance;
    if instance::running_support().is_some() {
        let dir = boundary_provision::platform::data_dir().map_err(|e| format!("{e:#}"))?;
        return instance::send(&dir, "support", instance::Request::Permissions)
            .map_err(|e| e.to_string());
    }
    let exe = support_to_start().ok_or("DeskVNC Support is not on this computer")?;
    // Windows cannot replace a running program, so DeskVNC's next installer
    // could not update the copy it carries while that copy runs as the app.
    // The person's own installed copy runs instead, put there from it, and
    // DeskVNC keeps that one up to date from then on.
    #[cfg(windows)]
    let exe = if boundary_provision::sync::is_bundled(&exe) {
        own_copy_of(&exe).unwrap_or(exe)
    } else {
        exe
    };
    boundary_provision::sync::launch(&exe, &["--permissions"], false).map_err(|e| e.to_string())
}

/// Put the copy DeskVNC carries where a person's own DeskVNC Support is
/// installed, and return that place.
#[cfg(windows)]
fn own_copy_of(bundled: &std::path::Path) -> Option<PathBuf> {
    let target = boundary_provision::instance::support_copies()
        .get(1)?
        .clone();
    std::fs::create_dir_all(target.parent()?).ok()?;
    std::fs::copy(bundled, &target).ok()?;
    Some(target)
}

/// What DeskVNC did with the DeskVNC Support it carries, for Get help.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncView {
    /// "working" while it runs, then "done".
    state: &'static str,
    /// The version DeskVNC carries.
    version: Option<String>,
    /// One line: "DeskVNC Support X, updated with DeskVNC", or what is left.
    summary: String,
    /// A copy needs an administrator: Set up does it, with one prompt.
    needs_admin: bool,
    /// Something did not work: Try again.
    failed: bool,
}

static SYNC: std::sync::Mutex<Option<SyncView>> = std::sync::Mutex::new(None);

fn set_sync(view: Option<SyncView>) {
    *SYNC.lock().unwrap_or_else(|e| e.into_inner()) = view;
}
fn sync_view() -> Option<SyncView> {
    SYNC.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Bring every installed DeskVNC Support up to the one this DeskVNC
/// carries, by running that copy with `--update-installed`. Nothing comes
/// from the internet. A build of DeskVNC that carries none (one from a
/// checkout) leaves everything as it is.
fn sync_support() {
    use boundary_provision::{instance, sync};
    let Some(bundled) = sync::bundled_support() else {
        set_sync(None);
        return;
    };
    let version = instance::support_version(&bundled);
    set_sync(Some(SyncView {
        state: "working",
        version: version.clone(),
        summary: "Bringing DeskVNC Support up to the version that came with DeskVNC".into(),
        needs_admin: false,
        failed: false,
    }));
    let output = sync::command(&bundled, &["--update-installed"]).output();
    let view = match output {
        Ok(output) if output.status.success() => {
            match serde_json::from_slice::<sync::Report>(&output.stdout) {
                Ok(report) => SyncView {
                    state: "done",
                    version: Some(report.version.clone()),
                    summary: report.summary(),
                    needs_admin: report.needs_admin(),
                    failed: report.failed(),
                },
                Err(error) => failed(
                    version,
                    format!("it answered something unexpected ({error})"),
                ),
            }
        }
        Ok(output) => failed(
            version,
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ),
        Err(error) => failed(version, error.to_string()),
    };
    set_sync(Some(view));
}

fn failed(version: Option<String>, why: String) -> SyncView {
    SyncView {
        state: "done",
        summary: format!(
            "DeskVNC could not update DeskVNC Support{}: {}",
            version
                .as_deref()
                .map(|v| format!(" to {v}"))
                .unwrap_or_default(),
            if why.is_empty() {
                "no reason given"
            } else {
                &why
            }
        ),
        version,
        needs_admin: false,
        failed: true,
    }
}

/// Bring the installed DeskVNC Support up to the one DeskVNC carries again,
/// after something did not work the first time.
#[tauri::command]
pub async fn support_sync_installed() -> Result<(), String> {
    tokio::task::spawn_blocking(sync_support)
        .await
        .map_err(|e| e.to_string())
}
/// End one unattended helper's session.
#[tauri::command]

pub async fn support_end_unattended(
    app: AppHandle,
    support: Shared<'_>,
    id: u64,
) -> Result<(), String> {
    support.act(&app, |m| {
        if let Some(index) = m.active.iter().position(|a| a.id == id) {
            let active = m.active.remove(index);
            active.session.stop();
            m.say(format!("Ended {}'s session", active.name));
        }
        Ok(())
    })
}
/// Answer a helper who is not paired and asked to come in by this
/// computer's ID. `pair` lets them connect later without asking.
#[tauri::command]
pub async fn support_answer_ask(
    app: AppHandle,
    support: Shared<'_>,
    decision: String,
    allow_tools: bool,
    pair: bool,
) -> Result<(), String> {
    let approval = match decision.as_str() {
        "control" => Approval::Control,
        "view" => Approval::View,
        "deny" => Approval::Deny,
        _ => return Err("Unknown answer".into()),
    };
    support.act(&app, |m| {
        if matches!(approval, Approval::Control) && !m.input_permission {
            return Err(
                "Accessibility permission is needed for control. You can allow viewing now".into(),
            );
        }
        let ask = m.ask.take().ok_or("Nobody is asking to connect")?;
        let allowed = !matches!(approval, Approval::Deny);
        let tools = allowed && allow_tools && ask.tools;
        let pair = allowed && pair;
        match ask.answer {
            Reply::Local(answer) => {
                answer
                    .send(unattended::Asked {
                        approval,
                        tools,
                        clipboard: false,
                        pair,
                    })
                    .map_err(|_| format!("{} stopped waiting", ask.name))?;
                // The listener saves a pairing before it lets the helper in,
                // and the list is reloaded when they arrive; reading it here
                // would race it.
            }
            Reply::Service(id) => {
                use boundary_provision::handover;
                if !m.service_asks.contains(&id) {
                    return Err(format!("{} stopped waiting", ask.name));
                }
                let control = match approval {
                    Approval::Deny => None,
                    Approval::View => Some(false),
                    Approval::Control => Some(true),
                };
                let said = handover::Answer {
                    id,
                    control,
                    tools,
                    clipboard: false,
                };
                let dir = boundary_provision::platform::data_dir().map_err(|e| format!("{e:#}"))?;
                std::fs::write(dir.join(handover::ANSWER), said.note(handover::now_ms()))
                    .map_err(|e| format!("Could not answer: {e}"))?;
                // The service's copy never writes the person's settings, so
                // a pairing is saved here.
                if let (true, Some(control)) = (pair, control) {
                    m.access
                        .trust(&ask.peer, &ask.name, control)
                        .map_err(|e| format!("{e:#}"))?;
                    m.access.allow_tools(&ask.peer, tools);
                    m.save()?;
                    m.say(format!("{} is paired and can connect any time", ask.name));
                }
            }
        }
        Ok(())
    })
}
/// Stop one unattended helper's commands for the rest of their session.
#[tauri::command]
pub async fn support_stop_unattended_tools(
    app: AppHandle,
    support: Shared<'_>,
    id: u64,
) -> Result<(), String> {
    support.act(&app, |m| {
        let Some(active) = m.active.iter_mut().find(|a| a.id == id) else {
            return Ok(());
        };
        active.session.set_tools(false);
        active.tools = false;
        let name = active.name.clone();
        m.say(format!(
            "{name}'s tools can no longer run commands in this session"
        ));
        Ok(())
    })
}
#[tauri::command]
pub async fn support_request_screen_permission() -> Result<(), String> {
    boundary_platform::request_screen_permission();
    Ok(())
}
#[tauri::command]
pub async fn support_open_input_settings() -> Result<(), String> {
    boundary_platform::open_input_settings().map_err(|e| format!("{e:#}"))
}
#[tauri::command]
pub async fn support_save_network(
    app: AppHandle,
    support: Shared<'_>,
    profile: Profile,
) -> Result<(), String> {
    support.act(&app, |m| {
        if m.session.is_some() {
            return Err("End the session before changing how this computer connects".into());
        }
        profile.check_local().map_err(|e| e.to_string())?;
        boundary_provision::network::save(&profile)
            .map_err(|e| format!("Could not save settings: {e}"))?;
        m.network = profile;
        m.network_error = None;
        m.status = "Connection settings saved".into();
        m.error = false;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_keeps_the_newest_lines() {
        let mut lines = Vec::new();
        for n in 0..(ACTIVITY_LINES + 3) {
            keep(&mut lines, n.to_string());
        }
        assert_eq!(lines.len(), ACTIVITY_LINES);
        assert_eq!(lines.first().map(String::as_str), Some("3"));
    }

    /// Poll the model until `done` says so.
    async fn until(model: &mut Model, what: &str, mut done: impl FnMut(&mut Model) -> bool) {
        for _ in 0..300 {
            model.poll();
            if done(model) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {what}. Status: {}", model.status);
    }

    /// The whole attended path on this computer's real screen: share, a
    /// helper with tools knocks, the person allows viewing and their tools,
    /// a command runs and shows in the activity, then stopping the tools
    /// stops the next command and ending the session ends it.
    ///
    /// Ignored by default because it captures the real display, which a
    /// headless CI runner does not have. Run it with `--ignored`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore]
    async fn a_helper_is_approved_runs_a_command_and_is_stopped() {
        use boundary_session::tools::{Reply, Request};
        let mut model = Model::new();
        // Loopback only: no relay, no code service, nothing leaves this
        // computer. `options` does not validate, so loopback is allowed here.
        model.network = Profile::Private {
            address: "127.0.0.1".parse().unwrap(),
        };
        model.network_error = None;
        model.share().unwrap();
        until(&mut model, "the invitation", |m| !m.invitation.is_empty()).await;
        assert!(
            !model.codes_available(),
            "a private network uses no code service"
        );

        let helper = boundary_session::viewer_with_tools(
            model.invitation.clone(),
            "Test helper".into(),
            boundary_session::HostOptions {
                relay: false,
                relay_url: None,
                bind_ip: None,
            },
            None,
        );
        until(&mut model, "the approval", |m| m.pending.is_some()).await;
        let pending = model.view().pending.unwrap();
        assert_eq!(pending.name, "Test helper");
        assert!(pending.tools);
        model.answer(Approval::View, true, false).unwrap();
        until(&mut model, "the connection", |m| m.connected).await;
        assert!(model.tools && model.tools_offered && !model.control);

        let client = {
            let mut client = None;
            for _ in 0..100 {
                client = helper.tools();
                if client.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            client.expect("the helper got no tools client")
        };
        let run = Request::Run {
            command: "echo get-help-works".into(),
            cwd: None,
            env: vec![],
            timeout_ms: 20_000,
            max_output: 65_536,
        };
        let (reply, body) = client
            .call(&run, &[], Duration::from_secs(30))
            .await
            .unwrap();
        assert!(
            matches!(reply, Reply::Ran { code: Some(0), .. }),
            "{reply:?}"
        );
        assert!(String::from_utf8_lossy(&body).contains("get-help-works"));
        until(&mut model, "the activity line", |m| {
            m.activity.iter().any(|l| l.contains("get-help-works"))
        })
        .await;

        model.session.as_ref().unwrap().set_tools(false);
        model.tools = false;
        let (reply, _) = client
            .call(&run, &[], Duration::from_secs(30))
            .await
            .unwrap();
        assert!(matches!(reply, Reply::Refused(_)), "{reply:?}");

        model.stop();
        assert!(model.session.is_none() && !model.connected);
        drop(helper);
    }
}
