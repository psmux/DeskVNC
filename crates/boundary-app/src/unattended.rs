//! Unattended access in the support app: the settings a person sees, the
//! listener that runs while it is on, and the window that says so whenever a
//! helper is connected.
//!
//! Everything lives beside the network settings in the app's data folder:
//! `machine.key`, this computer's lasting identity, and `access.json`, who may
//! come in. The listener reads `access.json` again on every connection, so a
//! change here applies at once.

use anyhow::{Context, Result};
use boundary_session::{
    Approval, Session,
    permissions::Permissions,
    unattended::{self, Access, Asked, Listener, MIN_PASSWORD, Notice},
};
use eframe::egui;
use std::path::PathBuf;

use crate::theme;

/// A helper connected with nobody's approval, held so the person at the
/// computer can see it and end it.
pub struct Active {
    pub name: String,
    /// Their key.
    pub peer: String,
    /// Let in by the unattended password.
    pub by_password: bool,
    pub control: bool,
    /// Whether their tools may run commands and copy files.
    pub tools: bool,
    /// Whether they are shown what the person here copies.
    pub clipboard: bool,
    /// What their tools did, and clipboard text that went either way, newest
    /// last.
    pub activity: Vec<String>,
    pub session: Session,
}

/// A helper that is not paired asking to come in by this computer's ID.
pub struct Ask {
    name: String,
    peer: String,
    tools: bool,
    allow_tools: bool,
    /// The helper can carry clipboard text, so the person is asked.
    clipboard: bool,
    /// Off until they tick it.
    allow_clipboard: bool,
    pair: bool,
    answer: Reply,
}

/// Where the person's answer about a helper goes.
enum Reply {
    /// To this app's own listener.
    Local(tokio::sync::oneshot::Sender<Asked>),
    /// To the copy the service runs, which has no window to ask in and
    /// passed the question on: the question's id.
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

pub struct Unattended {
    access_path: PathBuf,
    machine: String,
    key: Option<boundary_session::unattended::SecretKey>,
    pub access: Access,
    listener: Option<Listener>,
    /// Held while listening, so DeskVNC on this computer does not listen
    /// as the same ID at the same time.
    claim: Option<std::fs::File>,
    /// Whether the service is installed, and when that was last looked at.
    service_seen: Option<(std::time::Instant, bool)>,
    /// Helpers connected unattended now, in the order they came in.
    pub active: Vec<Active>,
    /// How many helpers have connected unattended since the app started,
    /// so the window can tell a new session from the same ones.
    pub connections: u64,
    ask: Option<Ask>,
    reachable: bool,
    password: String,
    confirm: String,
    message: String,
    error: bool,
    autostart: bool,
    /// What the sign in entry starts, when that is another copy than the
    /// one it should or a copy that is gone, and repairing it did not work.
    autostart_stale: Option<String>,
    /// The paired helper whose list is open on the Permissions page.
    editing: Option<String>,
    /// When the settings file last changed as this app knows it, so a change
    /// DeskVNC's Get help made is read in.
    access_seen: Option<std::time::SystemTime>,
    /// Whether the copy at the sign in screen is set up.
    login: bool,
    /// Setting that up or taking it away, which waits on an administrator.
    login_change: Option<std::sync::mpsc::Receiver<(bool, Result<()>)>>,
    /// The person said no to the notice offering the copy at the sign in
    /// screen, or took that copy away themselves.
    login_notice_dismissed: bool,
    /// Why the copy at the sign in screen should be set up again, if it
    /// should: it runs from where the person can change it, or it is
    /// another version than this app.
    refresh: Option<crate::login::Refresh>,
    /// The person said Not now to that, for as long as this app runs.
    refresh_later: bool,
    /// Not listening for now, because another copy is: the one at the sign
    /// in or lock screen. Picked up again when it hands over.
    handed_over: bool,
    checked: std::time::Instant,
    /// The questions the copy the service runs passed on and still waits
    /// on, those already put to the person, and when they were last read.
    service_asks: Vec<u64>,
    service_asks_shown: Vec<u64>,
    service_asks_read: Option<std::time::Instant>,
    /// The window, woken when the listener has something to say.
    ctx: egui::Context,
    /// The Copy button on this computer's ID.
    copier: crate::copy::Copier,
    /// What is in place: the service, the firewall, the administrator's
    /// choices and this process's rights. Read when the screen opens.
    status: crate::setup::Status,
    status_read: bool,
    /// The one elevated step, while Windows asks.
    setup_change: Option<std::sync::mpsc::Receiver<Result<()>>>,
    /// Running commands as the system account, waiting for the second
    /// question: the helper's key (`None` for the password), a name, and
    /// whether it came from Select all, which ticks the rest of their list
    /// too once the person agrees.
    system_question: Option<(Option<String>, String, bool)>,
    /// The password's list, while it is being chosen.
    password_list: Option<Permissions>,
    /// The person answered the notice offering the password's new list.
    password_notice_dismissed: bool,
    /// Helpers the copy at the sign in screen is serving now, by key and
    /// name, while it still holds this computer's ID.
    pub login_sessions: Vec<(String, String)>,
    /// The last lines of what helpers' tools ran as the system account.
    pub system_commands: Vec<String>,
}

/// The empty file that remembers the notice about the password's list was
/// answered.
/// Said while the copy the service starts answers for this computer.
const SERVICE_ANSWERS: &str = "The service answers helpers for this computer, before and after anyone signs in. They are shown here while connected";
const PASSWORD_NOTICE: &str = "password-list-notice-dismissed";
/// The time, in seconds, of the last pairing from the sign in screen that
/// this app saved.
const PAIRINGS_MERGED: &str = "sign-in-screen-pairings-merged";

/// When `path` last changed.
fn modified(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// A file beside the machine ID.
fn data_file(name: &str) -> Option<PathBuf> {
    boundary_provision::platform::data_dir()
        .ok()
        .map(|dir| dir.join(name))
}

impl Unattended {
    /// Whether a helper who is not paired is waiting for an answer.
    pub fn asking(&self) -> bool {
        self.ask.is_some()
    }
    pub fn new(ctx: &egui::Context) -> Self {
        let mut this = Self {
            access_path: PathBuf::new(),
            machine: String::new(),
            key: None,
            access: Access::default(),
            listener: None,
            claim: None,
            service_seen: None,
            active: Vec::new(),
            connections: 0,
            ask: None,
            reachable: false,
            password: String::new(),
            confirm: String::new(),
            message: String::new(),
            error: false,
            autostart: autostart::enabled(),
            autostart_stale: None,
            editing: None,
            access_seen: None,
            login: crate::login::enabled(),
            login_change: None,
            login_notice_dismissed: notice_dismissed(),
            refresh: crate::login::refresh(),
            refresh_later: false,
            handed_over: false,
            checked: std::time::Instant::now(),
            service_asks: Vec::new(),
            service_asks_shown: Vec::new(),
            service_asks_read: None,
            ctx: ctx.clone(),
            copier: crate::copy::Copier::default(),
            status: crate::setup::Status::default(),
            status_read: false,
            setup_change: None,
            system_question: None,
            password_list: None,
            password_notice_dismissed: data_file(PASSWORD_NOTICE).is_some_and(|p| p.exists()),
            login_sessions: Vec::new(),
            system_commands: Vec::new(),
        };
        // Point an existing sign in entry at the copy it should start: the
        // installed one when there is one. An entry left by an older copy in
        // Downloads went on starting that copy after the service installed a
        // newer one. An entry that already starts the right copy is written
        // again too, so it picks up what this version adds (a restart after
        // a crash on macOS).
        if this.autostart && !autostart::repair().unwrap_or(false) {
            let _ = autostart::set(true);
        }
        this.autostart_stale = autostart::stale();
        // Said in the log too, for whoever looks at why the sign in screen
        // runs an older copy.
        if let (Some(refresh), Ok(dir)) = (
            this.refresh.as_ref(),
            boundary_provision::platform::data_dir(),
        ) {
            crate::journal::note(&dir, "unattended.log", &refresh.log_line());
        }
        match Self::load() {
            Ok((path, key, access)) => {
                this.machine = unattended::machine_id(&key);
                this.access_seen = modified(&path);
                this.access_path = path;
                this.key = Some(key);
                this.access = access;
                if this.access.enabled {
                    this.start();
                }
            }
            Err(error) => this.fail(format!("{error:#}")),
        }
        this
    }
    fn load() -> Result<(PathBuf, boundary_session::unattended::SecretKey, Access)> {
        let dir = boundary_provision::platform::data_dir()?;
        let key = unattended::load_or_create_key(&dir.join("machine.key"))
            .context("Cannot load this computer's identity")?;
        let path = dir.join("access.json");
        let access = Access::load(&path)?;
        Ok((path, key, access))
    }
    fn fail(&mut self, message: String) {
        self.message = message;
        self.error = true;
    }
    fn say(&mut self, message: impl Into<String>) {
        self.message = message.into();
        self.error = false;
    }
    fn save(&mut self) -> bool {
        match self.access.save(&self.access_path) {
            Ok(()) => {
                self.access_seen = modified(&self.access_path);
                true
            }
            Err(error) => {
                self.fail(format!("{error:#}"));
                false
            }
        }
    }
    /// Read the settings again when another app changed them: DeskVNC's
    /// Get help shows and changes this app's settings while this app
    /// answers. Switching unattended access on or off there takes effect.
    fn reload_if_changed(&mut self) {
        let now = modified(&self.access_path);
        if now.is_none() || now == self.access_seen {
            return;
        }
        let Ok(access) = Access::load(&self.access_path) else {
            return;
        };
        self.access_seen = now;
        let was = self.access.enabled;
        let was_keep = self.access.keep_answering;
        self.access = access;
        if self.access.enabled && was && was_keep != self.access.keep_answering {
            // Switched between the service answering and this app: let go
            // of the ID, or ask for it, as the setting now says.
            self.halt();
            self.start();
        } else if self.access.enabled && !was {
            self.start();
        } else if !self.access.enabled && was {
            self.halt();
        }
        self.ctx.request_repaint();
    }
    /// Start listening, if there is an identity to listen as.
    fn start(&mut self) {
        let Some(key) = self.key.clone() else { return };
        if self.listener.is_some() {
            return;
        }
        // The service answers for this computer before and after sign in,
        // with everything this app offers: this app never takes the ID from
        // it, and stays the person's window on who is connected.
        if self.service_answers() {
            if !self.handed_over {
                self.say(SERVICE_ANSWERS);
            }
            self.handed_over = true;
            return;
        }
        // One answerer per computer: DeskVNC, this app, or the copy at the
        // sign in or lock screen. Whoever holds the claim has the ID; this
        // copy keeps asking and takes over when the holder lets go.
        match boundary_provision::platform::claim_unattended() {
            Ok(Some(claim)) => {
                self.claim = Some(claim);
                self.handed_over = false;
            }
            Ok(None) => {
                // Tell the copy at the sign in screen this app is here and
                // waiting, so it hands the ID over as soon as nobody is
                // connected to it (see handover.rs). Never while the service
                // answers for this computer.
                if crate::handover::ask(cfg!(windows) && self.access.keep_answering)
                    && let Some(path) = data_file(crate::handover::WANTED)
                {
                    let _ = std::fs::write(path, crate::handover::now_ms().to_string());
                }
                if !self.handed_over {
                    self.say("DeskVNC, or the copy at the sign in or lock screen, is answering unattended connections for this computer. This app takes over when it stops");
                }
                self.handed_over = true;
                return;
            }
            Err(error) => {
                self.fail(format!("{error:#}"));
                return;
            }
        }
        let mut listener = unattended::listen(
            boundary_session::HostOptions::default(),
            key,
            self.access_path.clone(),
            // The primary display, found when a helper arrives: nobody is
            // there to pick another, and a sleeping screen lists none now.
            boundary_platform::open_primary,
        );
        // A helper asking to come in wakes the window, which otherwise draws
        // nothing while it waits.
        let (_, stand_in) = tokio::sync::mpsc::channel(1);
        let notices = std::mem::replace(&mut listener.notices, stand_in);
        listener.notices = crate::wake::relay(notices, self.ctx.clone());
        self.listener = Some(listener);
        self.say("Starting unattended access");
    }
    /// Whether the copy the service starts answers for this computer, so
    /// this app must not take the ID: "Keep this computer reachable through
    /// the service" is on and the service is installed. Looked at once a
    /// minute, as asking Windows starts a program.
    fn service_answers(&mut self) -> bool {
        if !cfg!(windows) || !self.access.keep_answering {
            return false;
        }
        match self.service_seen {
            Some((at, installed)) if at.elapsed() < std::time::Duration::from_secs(60) => installed,
            _ => {
                let installed = crate::login::enabled();
                self.service_seen = Some((std::time::Instant::now(), installed));
                installed
            }
        }
    }
    fn halt(&mut self) {
        self.listener = None;
        self.claim = None;
        self.active.clear();
        self.reachable = false;
        self.handed_over = false;
    }
    /// Hand this computer's ID to the copy the service starts at the lock
    /// screen, which can see it, and take it back after.
    fn hand_over(&mut self) {
        if self.checked.elapsed() < std::time::Duration::from_secs(1) {
            return;
        }
        self.checked = std::time::Instant::now();
        if !self.access.enabled {
            return;
        }
        if self.login && screen_locked() {
            // A helper already in stays in on Windows, seeing and typing on
            // the lock screen through the service's SYSTEM copy, rather than
            // being cut off to connect again to the copy at the lock screen.
            // The ID goes to that copy once they leave.
            if self.listener.is_some() && !self.active.is_empty() && secure_desktop_served() {
                return;
            }
            if self.listener.is_some() {
                self.halt();
                self.handed_over = true;
                self.say("The screen is locked. The copy at the lock screen answers helpers until it is unlocked");
            }
        } else if self.handed_over && self.listener.is_none() {
            self.start();
        }
    }
    /// Let the helper of the current attended session in any time, and tell
    /// them this computer's ID so they can save it.
    /// What they may do later starts as what they may do now, so `tools`
    /// and `clipboard` are what the person allows in this session.
    pub fn pair(
        &mut self,
        session: &Session,
        peer: &str,
        name: &str,
        tools: bool,
        clipboard: bool,
    ) {
        if let Err(error) = self.access.trust(peer, name, true) {
            self.fail(format!("{error:#}"));
            return;
        }
        self.access.allow_tools(peer, tools);
        self.access.allow_clipboard(peer, clipboard);
        let was_enabled = self.access.enabled;
        self.access.enabled = true;
        if !self.save() {
            return;
        }
        self.start();
        if !was_enabled {
            self.reachable_before_sign_in();
        }
        match session.offer_pairing(self.machine.clone(), computer_name()) {
            Ok(()) => self.say(format!(
                "{name} can now connect to this computer any time. Remove them under Unattended access to stop it"
            )),
            Err(error) => self.fail(format!("{error:#}")),
        }
    }
    /// The person changed what a helper may do during a session with them.
    /// When that helper is paired, the change is kept in their entry too,
    /// so it holds for their next connection and after a restart. Before,
    /// the sharing screen's checkbox changed the session alone, and a
    /// helper whose tools were allowed after pairing found them taken back
    /// after the next restart.
    pub fn remember(&mut self, peer: &str, tools: Option<bool>, clipboard: Option<bool>) {
        let Some(helper) = self.access.helpers.iter_mut().find(|h| h.id == peer) else {
            return;
        };
        let mut p = helper.permissions();
        remember_choice(&mut p, tools, clipboard);
        if p != helper.permissions() {
            helper.set_permissions(p);
            self.save();
        }
    }
    pub fn is_paired(&self, peer: &str) -> bool {
        self.access.helpers.iter().any(|h| h.id == peer)
    }
    pub fn enabled(&self) -> bool {
        self.access.enabled
    }
    /// Whether the window has to look once a second for the lock screen
    /// copy to hand the ID back, which sends no event.
    pub fn needs_checks(&self) -> bool {
        self.access.enabled && (self.login || self.handed_over)
    }
    /// This computer's lasting ID, the one a helper saves.
    pub fn machine_id(&self) -> &str {
        &self.machine
    }
    /// The word beside "Unattended access" on the home screen.
    pub fn label(&self) -> &'static str {
        label(self.access.enabled, self.reachable, self.handed_over)
    }
    /// Drain the listener. `true` when a helper has just come in, so the
    /// caller brings the window forward.
    /// Take in what the listener reported. True when a question arrived that
    /// somebody at this computer has to answer, so the window should show.
    pub fn poll(&mut self) -> bool {
        self.reload_if_changed();
        self.hand_over();
        self.read_sign_in_screen();
        let mut arrived = self.read_service_asks();
        let mut finished = None;
        if let Some(listener) = self.listener.as_mut() {
            while let Ok(notice) = listener.notices.try_recv() {
                match notice {
                    Notice::Ready { .. } => {
                        log(
                            &self.access_path,
                            &format!("listening, at {} ms", crate::handover::now_ms()),
                        );
                        self.reachable = true;
                        self.message =
                            "Unattended access is on. Paired helpers can connect any time".into();
                        self.error = false;
                    }
                    Notice::Status(status) => {
                        log(&self.access_path, &status);
                        self.message = status;
                        self.error = false;
                    }
                    Notice::Connected {
                        name,
                        peer,
                        control,
                        by_password,
                        session,
                        ..
                    } => {
                        log(&self.access_path, &format!("{name} connected"));
                        self.connections += 1;
                        if let Some(message) = after_connect(&self.message, &name) {
                            self.message = message;
                            self.error = false;
                        }
                        // Its events wake the window as they come, so the
                        // window keeps no timer while a helper is in.
                        let mut session = session;
                        let (_, stand_in) = tokio::sync::mpsc::channel(1);
                        let events = std::mem::replace(&mut session.events, stand_in);
                        session.events = crate::wake::relay(events, self.ctx.clone());
                        self.active.push(Active {
                            name,
                            peer,
                            by_password,
                            control,
                            tools: session.tools_allowed(),
                            clipboard: session.clipboard_read_allowed(),
                            activity: Vec::new(),
                            session,
                        });
                        // A paired helper needs no answer, so the window stays
                        // where it is; the tray icon says who is connected.
                    }
                    Notice::Ask {
                        name,
                        peer,
                        tools,
                        clipboard,
                        answer,
                    } => {
                        self.ask = Some(Ask {
                            name,
                            peer,
                            tools,
                            allow_tools: false,
                            clipboard,
                            allow_clipboard: false,
                            pair: false,
                            answer: Reply::Local(answer),
                        });
                        arrived = true;
                    }
                    Notice::Paired { name, .. } => {
                        log(
                            &self.access_path,
                            &format!("paired {name} after the password"),
                        );
                        if let Ok(access) = Access::load(&self.access_path) {
                            self.access = access;
                        }
                        self.error = false;
                        self.message = format!(
                            "{name} used the password and is now paired. Change or remove them under Paired helpers"
                        );
                    }
                    Notice::Refused { name, reason, .. } => {
                        log(&self.access_path, &format!("turned away {name}: {reason}"));
                        self.message = format!("Turned away {name}: {reason}");
                        self.error = false;
                    }
                    Notice::Finished(result) => {
                        log(&self.access_path, &format!("stopped listening: {result:?}"));
                        finished = Some(result);
                    }
                }
            }
        }
        let mut ended = Vec::new();
        for (index, active) in self.active.iter_mut().enumerate() {
            while let Ok(event) = active.session.events.try_recv() {
                match event {
                    boundary_session::Event::Control(control) => active.control = control,
                    boundary_session::Event::Activity(line) => {
                        active.activity.push(line);
                        let excess = active.activity.len().saturating_sub(crate::ACTIVITY_LINES);
                        active.activity.drain(..excess);
                    }
                    boundary_session::Event::Finished(result) => {
                        log(
                            &self.access_path,
                            &format!("{}'s session ended: {result:?}", active.name),
                        );
                        ended.push(index);
                        break;
                    }
                    _ => {}
                }
            }
        }
        for index in ended.into_iter().rev() {
            self.active.remove(index);
        }
        if let Some(result) = finished {
            self.halt();
            if let Err(error) = result {
                self.fail(format!("Unattended access stopped: {error:#}"));
            }
        }
        arrived
    }
    /// Ask the person about a helper who connected by this computer's ID
    /// without being paired. `control_ok` is whether this app may control
    /// the computer at all.
    pub fn prompt(&mut self, ctx: &egui::Context, control_ok: bool) {
        if self
            .ask
            .as_ref()
            .is_some_and(|ask| ask.answer.closed(&self.service_asks))
        {
            // The helper gave up, or nobody answered in time.
            self.ask = None;
        }
        let Some(ask) = self.ask.as_mut() else {
            return;
        };
        let mut decision = None;
        egui::Window::new("Approve this helper?")
            .id(egui::Id::unique("unattended ask"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(
                    egui::RichText::new(format!(
                        "{} is connecting with this computer's ID and wants to see your screen.",
                        ask.name
                    ))
                    .size(15.0),
                );
                theme::small(ui, "They are not paired with this computer. The name is supplied by the helper, so only allow someone you expect.");
                ui.add_space(6.0);
                theme::caption(ui, "Helper connection identity");
                ui.monospace(&ask.peer);
                if ask.tools {
                    ui.add_space(10.0);
                    ui.checkbox(
                        &mut ask.allow_tools,
                        "Also let their tools run commands and copy files on this computer",
                    );
                    theme::small(ui, "Their tools act as you, outside what the screen shows. Leave this off unless you asked for it.");
                }
                if ask.clipboard {
                    ui.add_space(10.0);
                    ui.checkbox(&mut ask.allow_clipboard, crate::SEE_WHAT_I_COPY);
                    theme::small(ui, crate::SEE_WHAT_I_COPY_NOTE);
                }
                ui.add_space(6.0);
                ui.checkbox(
                    &mut ask.pair,
                    "Let them connect any time without asking me again",
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(control_ok, theme::primary(ui, "Allow viewing and control"))
                        .clicked()
                    {
                        decision = Some(Approval::Control);
                    }
                    if ui.button("Allow viewing").clicked() {
                        decision = Some(Approval::View);
                    }
                    if ui.button("Decline").clicked() {
                        decision = Some(Approval::Deny);
                    }
                });
                if !control_ok {
                    theme::small(ui, "Accessibility permission is needed for control. You can allow viewing now.");
                } else if let Some(hint) = boundary_platform::control_hint() {
                    theme::small(ui, hint);
                }
            });
        if let Some(approval) = decision
            && let Some(ask) = self.ask.take()
        {
            let allowed = !matches!(approval, Approval::Deny);
            let pair = allowed && ask.pair;
            let asked = answer(&ask, approval);
            match ask.answer {
                Reply::Local(reply) => {
                    let _ = reply.send(asked);
                    if pair {
                        // The listener saved them; show the list as it now is.
                        if let Ok(access) = Access::load(&self.access_path) {
                            self.access = access;
                        }
                    }
                }
                Reply::Service(id) => {
                    self.answer_service(id, &ask.peer, &ask.name, &asked);
                }
            }
        }
    }
    /// A banner for each helper connected unattended, shown on top of
    /// everything. The person at the computer always sees who is in and can
    /// end any of them with one click.
    /// Offer the copy at the sign in screen when unattended access is on and
    /// that copy is missing, which is how a computer that switched unattended
    /// access on before it was set up automatically finds itself after an
    /// upgrade. Only the button asks for an administrator: Support never
    /// raises an administrator prompt on its own when it starts.
    pub fn login_notice(&mut self, ui: &mut egui::Ui) {
        self.poll_login_change(ui.ctx());
        // A copy at the sign in screen that runs from where the person can
        // change it, or that an update left behind, is never left as it is
        // without saying so.
        if let Some(refresh) = self
            .refresh
            .clone()
            .filter(|_| !self.refresh_later && self.login_change.is_none())
        {
            theme::card(ui, |ui| {
                ui.label(egui::RichText::new(refresh.title()).strong());
                theme::muted(ui, refresh.detail());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(refresh.button()).clicked() {
                        self.set_login(true);
                    }
                    if ui.button("Not now").clicked() {
                        self.refresh_later = true;
                    }
                });
                // Asked from here, the answer is shown here too.
                if self.error && !self.message.is_empty() {
                    ui.colored_label(theme::pal(ui.ctx()).danger, &self.message);
                }
            });
            ui.add_space(10.0);
        }
        if !show_login_notice(
            crate::login::SUPPORTED,
            self.access.enabled,
            self.login,
            self.login_notice_dismissed,
            self.login_change.is_some(),
        ) {
            return;
        }
        theme::card(ui, |ui| {
            ui.label(
                egui::RichText::new("Unattended access stops when this computer restarts").strong(),
            );
            theme::muted(
                ui,
                "Until somebody signs in, paired helpers cannot reach it. Setting that up asks for an administrator once.",
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Set it up").clicked() {
                    self.set_login(true);
                }
                if ui.button("Not now").clicked() {
                    self.dismiss_login_notice();
                }
            });
        });
        ui.add_space(10.0);
    }
    fn dismiss_login_notice(&mut self) {
        self.login_notice_dismissed = true;
        if let Some(path) = notice_path() {
            let _ = std::fs::write(path, b"");
        }
    }
    pub fn banner(&mut self, ui: &mut egui::Ui) {
        let mut end = None;
        let mut stop_tools = None;
        let mut stop_clipboard = None;
        let mut stop_sound = None;
        for (index, active) in self.active.iter().enumerate() {
            let name = &active.name;
            let tools = active.tools;
            let clipboard = active.clipboard;
            let hearing = *active.session.sound_sending().borrow();
            egui::Frame::new()
                .fill(theme::pal(ui.ctx()).danger)
                .inner_margin(14.0)
                .corner_radius(10.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{name} is connected to this computer{}",
                                if active.control {
                                    " and can use the mouse and keyboard"
                                } else {
                                    ", watching"
                                }
                            ))
                            .color(egui::Color32::WHITE)
                            .strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("End their session").clicked() {
                                end = Some(index);
                            }
                            if tools && ui.button("Stop their commands").clicked() {
                                stop_tools = Some(index);
                            }
                            if clipboard && ui.button("Stop showing what I copy").clicked() {
                                stop_clipboard = Some(index);
                            }
                            if hearing && ui.button(crate::STOP_SOUND).clicked() {
                                stop_sound = Some(index);
                            }
                        });
                    });
                    if tools {
                        ui.label(
                            egui::RichText::new(
                                "Their tools can run commands and copy files on this computer.",
                            )
                            .color(egui::Color32::WHITE),
                        );
                    }
                    if clipboard {
                        ui.label(
                            egui::RichText::new("They see the text you copy on this computer.")
                                .color(egui::Color32::WHITE),
                        );
                    }
                    if hearing {
                        ui.label(egui::RichText::new(crate::HEARING).color(egui::Color32::WHITE));
                    }
                    for line in &active.activity {
                        ui.label(
                            egui::RichText::new(line)
                                .color(egui::Color32::WHITE)
                                .small(),
                        );
                    }
                });
            ui.add_space(8.0);
        }
        if let Some(active) = stop_tools.and_then(|i| self.active.get_mut(i)) {
            active.session.set_tools(false);
            active.tools = false;
            let name = active.name.clone();
            self.say(format!(
                "{name}'s tools can no longer run commands in this session"
            ));
        }
        if let Some(active) = stop_clipboard.and_then(|i| self.active.get_mut(i)) {
            active.session.set_clipboard_read(false);
            active.clipboard = false;
            let name = active.name.clone();
            self.say(format!(
                "{name} no longer sees what you copy in this session"
            ));
        }
        if let Some(active) = stop_sound.and_then(|i| self.active.get_mut(i)) {
            active.session.set_sound_allowed(false);
            let name = active.name.clone();
            self.say(format!(
                "{name} no longer hears this computer in this session"
            ));
        }
        if let Some(index) = end.filter(|&i| i < self.active.len()) {
            let active = self.active.remove(index);
            active.session.stop();
            self.say(format!("Ended {}'s session", active.name));
        }
    }
    /// The Unattended access settings, drawn inside a card on the Settings
    /// page.
    /// The switch, this computer's ID and starting at sign in, for the
    /// Settings page. Who may connect and what they may do live on the
    /// Permissions page. `true` when the person asked to open it.
    pub fn settings(&mut self, ui: &mut egui::Ui) -> bool {
        self.poll_setup_change(ui.ctx());
        self.poll_login_change(ui.ctx());
        theme::muted(
            ui,
            "Let people you trust connect to this computer when nobody is here to approve. Off unless you switch it on.",
        );
        ui.add_space(6.0);
        self.switch(ui);
        if self.access.enabled {
            ui.add_space(4.0);
            theme::caption(
                ui,
                if self.reachable {
                    "This computer's ID, reachable now"
                } else {
                    "This computer's ID"
                },
            );
            if theme::value_box(
                ui,
                &short(&self.machine),
                16.0,
                self.copier.label("id", "Copy"),
            ) {
                let machine = self.machine.clone();
                if !self.copier.copy(ui.ctx(), "id", &machine) {
                    self.fail(crate::copy::failed_hint().to_owned());
                }
            }
            theme::small(
                ui,
                "Copy gives the whole ID. A helper enters it as the partner ID, with the unattended password unless they were paired here.",
            );
        }
        let mut autostart = self.autostart;
        if ui
            .checkbox(
                &mut autostart,
                "Start DeskVNC Support when I sign in, so it is ready",
            )
            .changed()
        {
            match autostart::set(autostart) {
                Ok(()) => {
                    self.autostart = autostart;
                    self.autostart_stale = autostart::stale();
                }
                Err(error) => self.fail(format!("{error:#}")),
            }
        }
        self.autostart_repair_row(ui);
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            theme::small(
                ui,
                "What helpers may do, paired helpers, the password and what is set up on this computer:",
            );
        });
        let open = ui.button("Open Permissions").clicked();
        self.confirm_system_tools(ui.ctx());
        self.message_line(ui);
        open
    }

    /// The switch for unattended access itself.
    fn switch(&mut self, ui: &mut egui::Ui) {
        let mut enabled = self.access.enabled;
        if ui
            .checkbox(&mut enabled, "Allow unattended access to this computer")
            .changed()
        {
            self.access.enabled = enabled;
            if self.save() {
                if enabled {
                    self.start();
                    // Everything that needs an administrator, in one step.
                    self.set_up(None);
                } else {
                    self.halt();
                    self.say("Unattended access is off. Nobody can connect without your approval");
                }
            }
        }
    }

    /// A line under starting at sign in, when the entry starts another copy
    /// than the installed one and repairing it on start did not work.
    fn autostart_repair_row(&mut self, ui: &mut egui::Ui) {
        if !self.autostart {
            return;
        }
        let Some(stale) = self.autostart_stale.clone() else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            theme::small(ui, &stale);
            if ui.button("Fix it").clicked() {
                match autostart::set(true) {
                    Ok(()) => {
                        self.autostart_stale = autostart::stale();
                        self.say("It starts the installed copy now");
                    }
                    Err(error) => self.fail(format!("{error:#}")),
                }
            }
        });
    }

    fn message_line(&self, ui: &mut egui::Ui) {
        if !self.message.is_empty() {
            ui.colored_label(
                if self.error {
                    theme::pal(ui.ctx()).danger
                } else {
                    theme::pal(ui.ctx()).success
                },
                &self.message,
            );
        }
    }

    /// The Permissions page: what is set up on this computer and the one
    /// button that sets up the rest, then what this computer allows, each
    /// paired helper with what they may do, and the password. Shown with
    /// unattended access off too, with the switch, so the person finds it.
    pub fn permissions(&mut self, ui: &mut egui::Ui) {
        self.poll_setup_change(ui.ctx());
        self.poll_login_change(ui.ctx());
        if !self.status_read {
            self.status = crate::setup::status();
            self.status_read = true;
        }
        self.message_line(ui);
        theme::card(ui, |ui| {
            theme::title(ui, "Unattended access");
            ui.add_space(6.0);
            if self.access.enabled {
                theme::muted(
                    ui,
                    format!(
                        "On. {} {}",
                        match self.access.helpers.len() {
                            0 => "No helper is paired yet.".to_owned(),
                            1 => "One paired helper may connect.".to_owned(),
                            n => format!("{n} paired helpers may connect."),
                        },
                        if self.access.has_password() {
                            "The unattended password is set."
                        } else {
                            "No unattended password."
                        }
                    ),
                );
            } else {
                theme::muted(
                    ui,
                    "Off. Nobody connects without you clicking Allow. Switch it on to let the helpers below, or anyone with the unattended password, connect when nobody is here, with only what you allow on this page.",
                );
            }
            self.switch(ui);
            self.autostart_repair_row(ui);
            self.service_settings(ui);
        });
        if self.access.enabled {
            ui.add_space(12.0);
            theme::card(ui, |ui| {
                theme::title(ui, "Set up on this computer");
                ui.add_space(6.0);
                self.setup_rows(ui);
            });
        }
        ui.add_space(12.0);
        theme::card(ui, |ui| {
            theme::title(ui, "What helpers may do on this computer");
            ui.add_space(6.0);
            self.computer_list(ui);
        });
        ui.add_space(12.0);
        theme::card(ui, |ui| {
            theme::title(ui, "Paired helpers");
            ui.add_space(6.0);
            self.paired_helpers(ui);
        });
        ui.add_space(12.0);
        theme::card(ui, |ui| {
            theme::title(ui, "Unattended password");
            ui.add_space(6.0);
            self.password_settings(ui);
        });
        self.confirm_system_tools(ui.ctx());
    }

    /// The choices that only mean something once the service is installed
    /// on Windows: whether it keeps answering helpers for this computer, and
    /// which account helpers' commands and files run as. Without the
    /// service, Set up everything that is missing offers to install it.
    fn service_settings(&mut self, ui: &mut egui::Ui) {
        use boundary_session::permissions::RunAs;
        if !cfg!(windows) || !self.access.enabled || !self.login {
            return;
        }
        ui.add_space(8.0);
        let mut keep = self.access.keep_answering;
        if ui
            .checkbox(
                &mut keep,
                "Keep this computer reachable through the service (recommended)",
            )
            .changed()
        {
            self.access.keep_answering = keep;
            if self.save() {
                // Let go of the ID, or ask for it, as the setting now says.
                self.halt();
                self.start();
            }
        }
        theme::small(
            ui,
            "The service answers helpers before and after anyone signs in, even if this app is closed.",
        );
        ui.add_space(6.0);
        ui.label("Helper commands and files run as");
        let mut run_as = self.access.run_as;
        ui.indent("run as", |ui| {
            for (choice, label, hint) in [
                (
                    RunAs::Person,
                    "The person signed in",
                    "With the rights they normally work with.",
                ),
                (
                    RunAs::Administrator,
                    "The person, with full administrator rights",
                    "Commands can change anything an administrator can, without a permission prompt. An administrator agrees to this once.",
                ),
                (
                    RunAs::System,
                    "The system account",
                    "Full control of this computer. Only helpers allowed to run commands as the system account, below, may run commands at all.",
                ),
            ] {
                ui.radio_value(&mut run_as, choice, label);
                theme::small(ui, hint);
            }
        });
        if run_as != self.access.run_as {
            self.access.run_as = run_as;
            if self.save() && self.admin_wanted() != self.status.admin {
                // Full administrator rights are an administrator's choice,
                // written by the elevated step like starting elevated.
                self.say(
                    "Click Set up everything that is missing to apply this. Windows asks once.",
                );
            }
        }
        if self.access.run_as == RunAs::Administrator && !self.status.admin.tools_elevated {
            let busy = self.setup_change.is_some() || self.login_change.is_some();
            ui.horizontal_wrapped(|ui| {
                theme::small(
                    ui,
                    "An administrator has not agreed to this yet, so commands run as the person signed in for now.",
                );
                if ui
                    .add_enabled(!busy, egui::Button::new("Apply as administrator"))
                    .clicked()
                {
                    self.set_up(None);
                }
            });
        }
    }

    /// What this computer allows any helper.
    fn computer_list(&mut self, ui: &mut egui::Ui) {
        theme::muted(ui, self.access.computer.summary());
        theme::small(
            ui,
            "Each paired helper, and the password, can be given less than this, never more.",
        );
        let mut computer = self.access.computer;
        let changed = crate::access_ui::list(ui, "computer", &mut computer, false, false);
        if changed.any {
            self.access.computer = computer;
            if self.save() && cfg!(windows) && self.admin_wanted() != self.status.admin {
                // Starting elevated at sign in follows the permission for
                // elevated windows, and only an administrator can change it.
                self.say(
                    "Click Set up everything that is missing to apply this. Windows asks once.",
                );
            }
        }
    }

    /// What DeskVNC did when it last brought the installed copies up to the
    /// DeskVNC Support it carries, when it did: "updated with DeskVNC", or
    /// what is left, with a way to try again. Never a dead end: a copy that
    /// needs an administrator is what the button above sets up.
    fn with_deskvnc(&mut self, ui: &mut egui::Ui) {
        use boundary_provision::sync;
        use std::sync::atomic::{AtomicBool, Ordering};
        static BUSY: AtomicBool = AtomicBool::new(false);
        let Some(report) = boundary_provision::platform::data_dir()
            .ok()
            .and_then(|dir| sync::recorded(&dir))
        else {
            return;
        };
        // Only about this version: a newer copy installed since knows better.
        if boundary_provision::instance::version_key(&report.version)
            < boundary_provision::instance::version_key(env!("CARGO_PKG_VERSION"))
        {
            return;
        }
        // Set up may have done since what was left for an administrator.
        let left = report.failed() || (report.needs_admin() && self.refresh.is_some());
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if BUSY.load(Ordering::Relaxed) {
                theme::small(ui, "Updating DeskVNC Support from DeskVNC…");
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(1));
                return;
            }
            if left {
                ui.colored_label(theme::pal(ui.ctx()).danger, report.summary());
                if report.from.is_file() && ui.small_button("Try again").clicked() {
                    BUSY.store(true, Ordering::Relaxed);
                    let from = report.from.clone();
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let _ = sync::command(&from, &["--update-installed"]).output();
                        BUSY.store(false, Ordering::Relaxed);
                        ctx.request_repaint();
                    });
                }
            } else {
                theme::small(
                    ui,
                    format!("DeskVNC Support {}, updated with DeskVNC", report.version),
                );
            }
        });
    }

    /// What is in place for unattended access, with the one button that
    /// sets up everything missing with one administrator prompt on top.
    fn setup_rows(&mut self, ui: &mut egui::Ui) {
        let busy = self.setup_change.is_some() || self.login_change.is_some();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !busy,
                    theme::primary(ui, "Set up everything that is missing"),
                )
                .on_hover_text("Asks for an administrator once, and only if something needs one.")
                .clicked()
            {
                self.set_up(None);
            }
            if ui.small_button("Look again").clicked() {
                self.status_read = false;
                self.login = crate::login::enabled();
            }
        });
        self.with_deskvnc(ui);
        ui.add_space(4.0);
        if crate::login::SUPPORTED {
            let label = if cfg!(target_os = "macos") {
                "Start before anyone signs in, at the login window"
            } else {
                "Start before anyone signs in, such as after a restart"
            };
            if crate::access_ui::state_row(ui, label, self.login, "Set up") {
                self.set_up(None);
            }
            if self.login
                && ui
                    .small_button("Stop starting before sign in")
                    .on_hover_text("Asks for an administrator. Helpers then reach this computer only once somebody signs in.")
                    .clicked()
            {
                self.set_login(false);
            }
        }
        if cfg!(any(windows, target_os = "macos", target_os = "linux")) {
            let firewall = if cfg!(windows) {
                "Allowed through Windows Firewall, so helpers on this network connect directly"
            } else if cfg!(target_os = "macos") {
                "Allowed through the macOS firewall, so helpers on this network connect directly"
            } else {
                "Allowed through ufw or firewalld, where one is on, so helpers on this network connect directly"
            };
            if crate::access_ui::state_row(ui, firewall, self.status.firewall, "Set up") {
                self.set_up(None);
            }
        }
        if crate::access_ui::state_row(
            ui,
            "Starts when you sign in, from the installed copy",
            self.autostart && self.autostart_stale.is_none(),
            "Set up",
        ) {
            match autostart::set(true) {
                Ok(()) => {
                    self.autostart = true;
                    self.autostart_stale = autostart::stale();
                }
                Err(error) => self.fail(format!("{error:#}")),
            }
        }
        if cfg!(windows) {
            // One row for every window a helper can reach: the service's
            // SYSTEM copy types all of their input when it answers here.
            if crate::access_ui::state_row(
                ui,
                "Helpers allowed every window can click and type in all of them: administrator windows, UAC prompts, the lock screen and Windows error messages",
                self.status.every_window || !self.access.computer.elevated,
                "Set up",
            ) {
                self.set_up(None);
            }
            theme::small(
                ui,
                format!(
                    "{}. {}",
                    crate::setup::integrity_words(self.status.integrity),
                    if self.status.every_window {
                        "Helpers' input goes through the service, which runs as the system account"
                    } else if !self.access.computer.elevated {
                        "Every window is not allowed for helpers, so they cannot use windows that run as administrator or Windows error messages"
                    } else {
                        "Until the service is set up, a helper cannot use windows that run as administrator, UAC prompts or Windows error messages"
                    }
                ),
            );
        }
        if cfg!(target_os = "macos") {
            if crate::access_ui::state_row(
                ui,
                "Screen Recording, so helpers see the screen",
                boundary_platform::screen_permission(),
                "Open System Settings",
            ) {
                boundary_platform::request_screen_permission();
                let _ = boundary_platform::open_screen_settings();
            }
            if crate::access_ui::state_row(
                ui,
                "Accessibility, so helpers can use the mouse and keyboard",
                boundary_platform::input_permission(),
                "Open System Settings",
            ) {
                let _ = boundary_platform::open_input_settings();
            }
            theme::small(
                ui,
                "DeskVNC Support does not use Input Monitoring. macOS asks for these two once and keeps them after a restart.",
            );
        }
    }

    /// The choices only an administrator may make, as this app wants them:
    /// who may run commands as the system account, and whether the app
    /// starts as administrator at sign in.
    fn admin_wanted(&self) -> boundary_session::permissions::SystemTools {
        crate::cli::admin_wanted(&self.status.admin, &self.access)
    }

    /// Set up everything missing in one elevated step, changing the system
    /// account grant for `system` (a helper's key, or `None` inside for the
    /// password) on the way.
    fn set_up(&mut self, system: Option<(Option<String>, bool)>) {
        if self.setup_change.is_some() || self.login_change.is_some() {
            return;
        }
        if !self.autostart && autostart::set(true).is_ok() {
            self.autostart = true;
        }
        // Looked at afresh, so nothing that is in place already asks for an
        // administrator again.
        self.status = crate::setup::status();
        self.status_read = true;
        #[cfg(windows)]
        {
            let mut admin = self.admin_wanted();
            if let Some((who, on)) = &system {
                admin.set(who.as_deref(), *on);
            }
            let plan = crate::setup::Plan {
                service: true,
                firewall: true,
                admin,
            };
            if self.status.service && self.status.firewall && plan.admin == self.status.admin {
                self.say("Everything is set up. Nothing needed an administrator");
                return;
            }
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(crate::login::elevated_setup(&plan));
            });
            self.setup_change = Some(rx);
            self.say("Windows asks once for an administrator, to set up the service, the firewall and what you chose");
        }
        #[cfg(not(windows))]
        {
            let _ = system;
            if self.status.service && self.status.firewall {
                self.say("Everything is set up. Nothing needed an administrator");
                return;
            }
            // The copy at the sign in screen and the firewall, set up in one
            // administrator step there too (see login.rs and service.rs).
            self.set_login(true);
        }
    }

    /// Take in the answer to the elevated step.
    fn poll_setup_change(&mut self, ctx: &egui::Context) {
        let Some(change) = self.setup_change.as_ref() else {
            return;
        };
        match change.try_recv() {
            Ok(Ok(())) => {
                self.setup_change = None;
                // The service's copy is in place now: the sign in entry
                // starts that one.
                let _ = autostart::repair();
                self.login = crate::login::enabled();
                self.status = crate::setup::status();
                self.refresh = crate::login::refresh();
                self.sync_system_tools();
                self.say("Set up. Nothing asks for an administrator again, after a restart too");
            }
            Ok(Err(error)) => {
                self.setup_change = None;
                self.status = crate::setup::status();
                self.fail(format!("{error:#}"));
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.setup_change = None,
        }
    }

    /// Mirror the administrator's file into the person's own list, which is
    /// only ever for showing.
    fn sync_system_tools(&mut self) {
        let admin = self.status.admin.clone();
        let mut changed = false;
        for helper in &mut self.access.helpers {
            let granted = admin.allows(&helper.id, false);
            changed |= helper.system_tools != granted;
            helper.system_tools = granted;
        }
        if let Some(p) = self.access.password_permissions.as_mut()
            && p.system_tools != admin.password
        {
            p.system_tools = admin.password;
            changed = true;
        }
        if changed {
            self.save();
        }
    }

    /// Every paired helper, with what each may do.
    fn paired_helpers(&mut self, ui: &mut egui::Ui) {
        if self.access.helpers.is_empty() {
            theme::small(
                ui,
                "None yet. During a support session, choose Let them connect any time to pair the helper. A helper who uses the unattended password is paired too.",
            );
        }
        let mut remove = None;
        let mut changed = false;
        let mut system = None;
        let mut select_all = None;
        let system_row = cfg!(windows) && self.login;
        let computer = self.access.computer;
        for (index, helper) in self.access.helpers.iter_mut().enumerate() {
            let editing = self.editing.as_deref() == Some(helper.id.as_str());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&helper.name).strong());
                ui.small(short(&helper.id));
                if helper.by_password {
                    ui.small("(paired after using the password)");
                }
                if ui.button(if editing { "Done" } else { "Edit" }).clicked() {
                    self.editing = (!editing).then(|| helper.id.clone());
                }
                if ui.button("Remove").clicked() {
                    remove = Some(index);
                }
            });
            // What they may do at a glance: their own list, within what this
            // computer allows.
            let granted = self.status.admin.allows(&helper.id, false);
            let mut effective = helper.permissions().and(computer);
            effective.system_tools = granted;
            theme::small(ui, format!("May: {}", effective.summary()));
            if editing {
                let salt = ("helper", helper.id.clone());
                ui.push_id(salt, |ui| {
                    let mut p = helper.permissions();
                    let got = crate::access_ui::list(ui, &helper.id, &mut p, system_row, granted);
                    if got.any {
                        p.system_tools = helper.system_tools;
                        helper.set_permissions(p);
                        changed = true;
                    }
                    if let Some(on) = got.system_tools {
                        system = Some((Some(helper.id.clone()), helper.name.clone(), on));
                    }
                    if got.select_all {
                        select_all = Some((Some(helper.id.clone()), helper.name.clone()));
                    }
                });
            }
            ui.add_space(4.0);
        }
        if let Some(index) = remove {
            let gone = self.access.helpers.remove(index);
            changed = true;
            self.say(format!("{} can no longer connect unattended", gone.name));
            // Nor run anything as the system account.
            if self.status.admin.allows(&gone.id, false) {
                self.set_up(Some((Some(gone.id), false)));
            }
        }
        if changed {
            self.save();
        }
        if let Some((who, name, on)) = system {
            self.ask_system_tools(who, name, on);
        }
        if let Some((who, name)) = select_all {
            self.system_question = Some((who, name, true));
        }
    }

    /// Start asking about running commands as the system account. Turning
    /// it off needs no second question.
    fn ask_system_tools(&mut self, who: Option<String>, name: String, on: bool) {
        if on {
            self.system_question = Some((who, name, false));
        } else {
            self.set_up(Some((who, false)));
        }
    }

    /// Tick everything else on the list of `who` (a helper's key, or `None`
    /// for the password's list being chosen), after the person agreed to
    /// Select all.
    fn select_everything(&mut self, who: Option<&str>) {
        match who {
            Some(id) => {
                if let Some(helper) = self.access.helpers.iter_mut().find(|h| h.id == id) {
                    let mut p = helper.permissions();
                    p.select(true);
                    p.system_tools = helper.system_tools;
                    helper.set_permissions(p);
                    self.save();
                }
            }
            None => {
                if let Some(p) = self.password_list.as_mut() {
                    p.select(true);
                }
            }
        }
    }

    /// The second, explicit question before a helper may run commands as
    /// the system account.
    fn confirm_system_tools(&mut self, ctx: &egui::Context) {
        let Some((who, name, select_all)) = self.system_question.clone() else {
            return;
        };
        let mut answer = None;
        egui::Window::new(if select_all {
            "Allow everything, including the system account?"
        } else {
            "Run commands as the system account?"
        })
            .id(egui::Id::unique("system tools question"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.label(
                    egui::RichText::new(if select_all {
                        format!(
                            "{name} would get everything on the list, including running any command at the sign in screen and while this computer is locked, as the system account."
                        )
                    } else {
                        format!(
                            "{name} would be able to run any command at the sign in screen and while this computer is locked, as the system account."
                        )
                    })
                    .size(15.0),
                );
                theme::small(ui, "The system account has full control of this computer: it can read every file, change every setting and add accounts. Nobody is signed in to see it happen. Every command is written to the helper activity log and shown on the sharing screen.");
                theme::small(ui, "Allow it only for someone you would hand an administrator password to. Windows asks for an administrator to confirm.");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(theme::primary(ui, "Allow, and ask Windows"))
                        .clicked()
                    {
                        answer = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(false);
                    }
                });
            });
        match answer {
            Some(true) => {
                self.system_question = None;
                if select_all {
                    self.select_everything(who.as_deref());
                }
                self.set_up(Some((who, true)));
            }
            Some(false) => self.system_question = None,
            None => {}
        }
    }

    /// The unattended password and what it grants.
    fn password_settings(&mut self, ui: &mut egui::Ui) {
        theme::muted(
            ui,
            match self.access.password_permissions {
                _ if !self.access.has_password() => "No password is set.".to_owned(),
                Some(p) if self.access.password_chosen() => {
                    let mut p = p.and(self.access.computer);
                    p.system_tools = self.status.admin.password;
                    format!("Set. A helper using it may: {}", p.summary())
                }
                _ => "Set. A helper using it may view and control.".to_owned(),
            },
        );
        theme::small(
            ui,
            format!(
                "Optional. Lets a helper who was never paired connect with this computer's ID and the password. At least {MIN_PASSWORD} characters. Five wrong tries pause it for 15 minutes."
            ),
        );
        // Settings saved before the list existed: the password still gives
        // viewing and control only, until the person chooses.
        if self.access.has_password()
            && !self.access.password_chosen()
            && !self.password_notice_dismissed
            && self.password_list.is_none()
        {
            theme::card(ui, |ui| {
                ui.label(egui::RichText::new("Choose what the password allows").strong());
                theme::muted(
                    ui,
                    "Today it lets a helper view and control, nothing more. You can now choose from the whole list, and a helper who uses the password is paired, so they come back without it.",
                );
                ui.horizontal(|ui| {
                    if ui.button("Show the list").clicked() {
                        self.password_list = Some(Permissions::password_default());
                    }
                    if ui.button("Keep it as it is").clicked() {
                        self.dismiss_password_notice();
                    }
                });
            });
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.password)
                    .password(true)
                    .hint_text("New password")
                    .desired_width(180.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.confirm)
                    .password(true)
                    .hint_text("Repeat it")
                    .desired_width(180.0),
            );
            if ui.button("Set password").clicked() {
                if self.password != self.confirm {
                    self.fail("The two passwords differ".into());
                } else {
                    match self.access.set_password(Some(&self.password)) {
                        Ok(()) => {
                            if self.save() {
                                self.say("Unattended password set. Choose below what it allows");
                                // Whoever sets or changes it sees the list.
                                self.password_list = Some(
                                    self.access
                                        .password_permissions
                                        .unwrap_or(Permissions::password_default()),
                                );
                            }
                        }
                        Err(error) => self.fail(format!("{error:#}")),
                    }
                }
                self.password.clear();
                self.confirm.clear();
            }
        });
        if self.access.has_password() {
            ui.horizontal(|ui| {
                if self.access.password_chosen()
                    && self.password_list.is_none()
                    && ui.button("Change what the password allows").clicked()
                {
                    self.password_list = self.access.password_permissions;
                }
                if ui.button("Remove the password").clicked() {
                    let _ = self.access.set_password(None);
                    self.password_list = None;
                    if self.save() {
                        self.say("Unattended password removed");
                    }
                }
            });
        }
        if let Some(mut p) = self.password_list {
            theme::card(ui, |ui| {
                ui.label(egui::RichText::new("A helper using the password may").strong());
                theme::small(
                    ui,
                    "They are paired with exactly this when they connect, and appear under Paired helpers, where you can change it or remove them.",
                );
                let system_row = cfg!(windows) && self.login;
                let got = crate::access_ui::list(
                    ui,
                    "password",
                    &mut p,
                    system_row,
                    self.status.admin.password,
                );
                if got.any {
                    self.password_list = Some(p);
                }
                if let Some(on) = got.system_tools {
                    self.ask_system_tools(None, "A helper using the password".into(), on);
                }
                if got.select_all {
                    self.system_question = Some((None, "A helper using the password".into(), true));
                }
                ui.horizontal(|ui| {
                    if ui.add(theme::primary(ui, "Save")).clicked() {
                        p.system_tools = self.status.admin.password;
                        self.access.password_permissions = Some(p);
                        if self.save() {
                            self.password_list = None;
                            self.dismiss_password_notice();
                            self.say("The password now allows what you ticked");
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.password_list = None;
                    }
                });
            });
        }
    }

    fn dismiss_password_notice(&mut self) {
        self.password_notice_dismissed = true;
        if let Some(path) = data_file(PASSWORD_NOTICE) {
            let _ = std::fs::write(path, b"");
        }
    }
}

impl Unattended {
    /// Read what the copy at the sign in screen wrote: who it serves now,
    /// helpers it paired after the password, which this app saves, and what
    /// helpers' tools ran as the system account. Once a second, right after
    /// [`Unattended::hand_over`] looked.
    fn read_sign_in_screen(&mut self) {
        if self.checked.elapsed() > std::time::Duration::from_millis(50) {
            return;
        }
        let Ok(dir) = boundary_provision::platform::data_dir() else {
            return;
        };
        let events = std::fs::read_to_string(dir.join(crate::handover::EVENTS)).unwrap_or_default();
        // Only while that copy holds the ID: otherwise it serves nobody.
        self.login_sessions = if self.listener.is_none() {
            crate::handover::serving(&events)
        } else {
            Vec::new()
        };
        let merged_path = dir.join(PAIRINGS_MERGED);
        let merged = std::fs::read_to_string(&merged_path)
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0u64);
        let pairings = crate::handover::paired_since(&events, merged);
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
            if self.save() {
                let _ = std::fs::write(&merged_path, last.to_string());
            }
        }
        let commands = std::fs::read_to_string(dir.join(crate::login::SYSTEM_COMMANDS_LOG))
            .unwrap_or_default();
        let lines: Vec<&str> = commands.lines().collect();
        self.system_commands = lines[lines.len().saturating_sub(crate::ACTIVITY_LINES)..]
            .iter()
            .map(|line| {
                line.split_once(' ')
                    .map_or(*line, |(_, rest)| rest)
                    .to_string()
            })
            .collect();
    }

    /// Questions about helpers the copy the service runs passed on, as it
    /// has no window to ask in. True when one is to be put to the person
    /// now. Read at most every 300 ms, as the window may draw often.
    fn read_service_asks(&mut self) -> bool {
        if self
            .service_asks_read
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(300))
        {
            return false;
        }
        self.service_asks_read = Some(std::time::Instant::now());
        // While this app listens itself, that copy is not answering.
        let events = match (&self.listener, data_file(crate::handover::EVENTS)) {
            (None, Some(path)) => std::fs::read_to_string(path).unwrap_or_default(),
            _ => String::new(),
        };
        let now = crate::handover::now_ms() / 1000;
        // A copy that ended without saying so left its questions open; the
        // helper has long been turned away by then.
        let limit = unattended::ASK_TIMEOUT.as_secs() + 5;
        let open: Vec<_> = crate::handover::asking(&events)
            .into_iter()
            .filter(|a| now.saturating_sub(a.at) < limit)
            .collect();
        self.service_asks = open.iter().map(|a| a.id).collect();
        if self.ask.is_some() {
            return false;
        }
        // DeskVNC asks while it runs; this app only when it does not, or
        // stopped while a question was still open.
        let viewer = data_file(crate::handover::VIEWER_ASKS)
            .and_then(|path| std::fs::read_to_string(path).ok())
            .is_some_and(|note| {
                crate::handover::fresh(&note, crate::handover::now_ms(), crate::handover::FRESH)
            });
        if viewer {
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
            allow_tools: false,
            clipboard: next.clipboard,
            allow_clipboard: false,
            pair: false,
            answer: Reply::Service(next.id),
        });
        true
    }

    /// Hand the person's answer to the copy the service runs, and pair the
    /// helper here if they said so: that copy never writes their settings.
    fn answer_service(&mut self, id: u64, peer: &str, name: &str, asked: &Asked) {
        let control = match asked.approval {
            Approval::Deny => None,
            Approval::View => Some(false),
            Approval::Control => Some(true),
        };
        let said = crate::handover::Answer {
            id,
            control,
            tools: asked.tools,
            clipboard: asked.clipboard,
        };
        if let Some(path) = data_file(crate::handover::ANSWER) {
            let _ = std::fs::write(path, said.note(crate::handover::now_ms()));
        }
        if let (true, Some(control)) = (asked.pair, control) {
            let paired = self.access.trust(peer, name, control).is_ok();
            self.access.allow_tools(peer, asked.tools);
            self.access.allow_clipboard(peer, asked.clipboard);
            if paired && self.save() {
                self.say(format!("{name} is paired and can connect any time"));
            }
        }
    }

    /// Ask the copy at the sign in screen to end a helper's session.
    fn end_sign_in_screen_session(&mut self, peer: &str, name: &str) {
        if let Some(path) = data_file(crate::handover::END) {
            let _ = std::fs::write(path, format!("{} {peer}", crate::handover::now_ms()));
        }
        self.say(format!("Ending {name}'s session"));
    }

    /// Banners for what the copy at the sign in screen still serves, the
    /// commands helpers ran as the system account, and an offer to pair a
    /// helper who came in with the password while the password does not
    /// pair on its own.
    pub fn sign_in_screen_banner(&mut self, ui: &mut egui::Ui) {
        let mut end = None;
        for (peer, name) in &self.login_sessions {
            egui::Frame::new()
                .fill(theme::pal(ui.ctx()).danger)
                .inner_margin(14.0)
                .corner_radius(10.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{name} is connected, since before you signed in or unlocked. Their session goes on as it was"
                            ))
                            .color(egui::Color32::WHITE)
                            .strong(),
                        );
                        if ui.button("End their session").clicked() {
                            end = Some((peer.clone(), name.clone()));
                        }
                    });
                });
            ui.add_space(8.0);
        }
        if let Some((peer, name)) = end {
            self.end_sign_in_screen_session(&peer, &name);
        }
        if !self.system_commands.is_empty() {
            theme::card(ui, |ui| {
                ui.label(
                    egui::RichText::new("Commands helpers ran as the system account").strong(),
                );
                for line in &self.system_commands {
                    ui.label(egui::RichText::new(line).small());
                }
            });
            ui.add_space(8.0);
        }
        let mut pair = None;
        for (index, active) in self.active.iter().enumerate() {
            if active.by_password && !self.is_paired(&active.peer) {
                ui.horizontal(|ui| {
                    ui.label(format!("{} used the unattended password.", active.name));
                    if ui
                        .button("Pair them, so they come back without it")
                        .clicked()
                    {
                        pair = Some(index);
                    }
                });
            }
        }
        if let Some(active) = pair.and_then(|i| self.active.get(i)) {
            let (peer, name) = (active.peer.clone(), active.name.clone());
            match self
                .access
                .pair(&peer, &name, self.access.password_grants(), true)
            {
                Ok(()) => {
                    if self.save() {
                        self.say(format!(
                            "{name} is paired. Change what they may do under Paired helpers"
                        ));
                    }
                }
                Err(error) => self.fail(format!("{error:#}")),
            }
        }
    }

    /// Take in the answer to setting the copy at the sign in screen up or
    /// taking it away, from wherever it was asked for.
    fn poll_login_change(&mut self, ctx: &egui::Context) {
        if let Some(change) = self.login_change.as_ref() {
            match change.try_recv() {
                Ok((on, Ok(()))) => {
                    self.login = on;
                    self.login_change = None;
                    let _ = autostart::repair();
                    // Taken away on purpose: the notice would only ask again.
                    if !on {
                        self.dismiss_login_notice();
                    }
                    #[cfg(target_os = "linux")]
                    let warning = on.then(crate::service::greeter_warning).flatten();
                    #[cfg(not(target_os = "linux"))]
                    let warning: Option<&str> = None;
                    let moved = on && self.refresh.is_some();
                    self.refresh = crate::login::refresh();
                    self.say(if let Some(warning) = warning {
                        warning
                    } else if moved {
                        "The sign in screen now runs this version, from a copy only an administrator can change"
                    } else if on {
                        "Paired helpers can now connect at the sign in screen too"
                    } else {
                        "Helpers can connect only once somebody signs in"
                    });
                }
                Ok((_, Err(error))) => {
                    self.login_change = None;
                    self.fail(format!("{error:#}"));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(250));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.login_change = None,
            }
        }
    }
    /// Set the copy at the sign in screen up, or take it away, on a thread,
    /// since it waits for an administrator.
    fn set_login(&mut self, on: bool) {
        if !crate::login::SUPPORTED || self.login_change.is_some() {
            return;
        }
        // The app in the tray takes over once somebody signs in.
        if on && !self.autostart && autostart::set(true).is_ok() {
            self.autostart = true;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send((on, crate::login::set(on)));
        });
        self.login_change = Some(rx);
        self.say("Waiting for an administrator to allow it");
    }
    /// Unattended access that stops at a restart until somebody signs in is
    /// not what anyone switching it on expects, so switching it on sets up
    /// the copy at the sign in screen too. The checkbox below still turns
    /// that part off.
    fn reachable_before_sign_in(&mut self) {
        if !self.login {
            self.set_login(true);
        }
    }
}

/// Apply what the person changed in a session to a paired helper's list.
fn remember_choice(p: &mut Permissions, tools: Option<bool>, clipboard: Option<bool>) {
    if let Some(tools) = tools {
        p.tools = tools;
    }
    if let Some(clipboard) = clipboard {
        p.clipboard = clipboard;
    }
}

/// Whether to offer setting up the copy at the sign in screen.
/// The person's answer to a helper who is not paired: nothing beyond
/// viewing and control unless they ticked it, and nothing at all when they
/// declined.
fn answer(ask: &Ask, approval: Approval) -> Asked {
    let allowed = !matches!(approval, Approval::Deny);
    Asked {
        approval,
        tools: allowed && ask.tools && ask.allow_tools,
        clipboard: allowed && ask.clipboard && ask.allow_clipboard,
        pair: allowed && ask.pair,
    }
}
fn show_login_notice(
    supported: bool,
    unattended_on: bool,
    copy_present: bool,
    dismissed: bool,
    changing: bool,
) -> bool {
    supported && unattended_on && !copy_present && !dismissed && !changing
}

/// The empty file that remembers the notice was answered with Not now. It
/// sits beside the machine ID and is never part of `access.json`.
fn notice_path() -> Option<PathBuf> {
    boundary_provision::platform::data_dir()
        .ok()
        .map(|dir| dir.join("sign-in-screen-notice-dismissed"))
}

fn notice_dismissed() -> bool {
    notice_path().is_some_and(|path| path.exists())
}

/// Whether the service's SYSTEM copy shows this app the secure desktop.
#[cfg(windows)]
fn secure_desktop_served() -> bool {
    boundary_platform::secure::served()
}
#[cfg(not(windows))]
fn secure_desktop_served() -> bool {
    false
}
/// Whether this session is on the physical screen and locked.
#[cfg(windows)]
pub(crate) fn screen_locked() -> bool {
    use boundary_platform::system;
    system::console().is_some_and(|c| c.locked && Some(c.session) == system::own_session())
}
/// Whether this session is off the screen. On Linux the screen of a locked
/// or switched away session shows the display manager's sign in screen, in
/// a session of its own that the service answers for, so this app lets go of
/// the machine ID until its own session is back on the screen.
#[cfg(target_os = "linux")]
pub(crate) fn screen_locked() -> bool {
    let Some(id) = std::env::var("XDG_SESSION_ID")
        .ok()
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()))
    else {
        return false;
    };
    // What sd_session_is_active reads, without starting a process each
    // second.
    let Ok(state) = std::fs::read_to_string(format!("/run/systemd/sessions/{id}")) else {
        return false;
    };
    let has = |want: &str| state.lines().any(|line| line.trim() == want);
    if has("ACTIVE=0") {
        return true;
    }
    // A Wayland session behind its lock screen, which this app cannot
    // capture and the service answers for. logind keeps the lock out of
    // that file, so this asks, but only for a Wayland session on the screen.
    has("TYPE=wayland")
        && std::process::Command::new("loginctl")
            .args(["show-session", &id, "-p", "LockedHint"])
            .output()
            .is_ok_and(|o| locked_hint(&String::from_utf8_lossy(&o.stdout)))
}
#[cfg(target_os = "linux")]
fn locked_hint(properties: &str) -> bool {
    properties
        .lines()
        .any(|line| line.trim() == "LockedHint=yes")
}
#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn screen_locked() -> bool {
    false
}

/// Write to `unattended.log` beside the machine ID and `access.json`.
fn log(access_path: &std::path::Path, line: &str) {
    if let Some(dir) = access_path.parent() {
        crate::journal::note(dir, "unattended.log", line);
    }
}

/// The state of unattended access in a word or two.
///
/// When DeskVNC, or the copy at the sign in or lock screen, holds the claim,
/// this app does not listen and never becomes reachable itself, but helpers
/// still get in through that copy, so it is on.
/// What the unattended status says once `name` connects, when what it said
/// before is about their last session ending. A helper whose link dropped
/// comes straight back, and "Helper stopped responding" stayed under their
/// banner for as long as the new session ran. `None` keeps what it says.
fn after_connect(message: &str, name: &str) -> Option<String> {
    message
        .starts_with(&format!("{name}'s session ended"))
        .then(|| format!("{name} connected again"))
}

fn label(enabled: bool, reachable: bool, handed_over: bool) -> &'static str {
    match (enabled, reachable, handed_over) {
        (false, _, _) => "Off",
        (true, true, _) => "On",
        (true, false, true) => "On, answered by DeskVNC",
        (true, false, false) => "Starting",
    }
}

/// An ID shortened for display; the Copy button gives the whole one.
pub fn short(id: &str) -> String {
    if id.len() > 16 {
        format!("{}…{}", &id[..8], &id[id.len() - 8..])
    } else {
        id.to_string()
    }
}

/// What to call this computer when a helper saves it.
pub fn computer_name() -> String {
    boundary_provision::platform::computer_name()
}

/// Starting the app, in the background, when the person signs in.
pub mod autostart {
    use anyhow::Result;
    use boundary_provision::autostart::{self, Entry, State};
    use std::path::{Path, PathBuf};

    const ENTRY: Entry = Entry {
        name: "DeskVNC Support",
        label: "com.psmux.deskvnc.support",
        file: "deskvnc-support",
    };
    /// Whether there is a sign in entry, current or in need of repair.
    pub fn enabled() -> bool {
        autostart::enabled(ENTRY)
    }
    /// The entry against the copy it should start.
    pub fn state() -> State {
        autostart::state(ENTRY, &preferred())
    }
    /// A line for the settings when the entry needs repair, else `None`.
    pub fn stale() -> Option<String> {
        match state() {
            State::Stale(Some(program)) => Some(format!(
                "Signing in starts {}, which is missing or is not the copy installed here.",
                program.display()
            )),
            State::Stale(None) => Some("Signing in starts a copy this app cannot read.".into()),
            State::Off | State::Current => None,
        }
    }
    /// Switch the entry on, for the preferred copy, or off.
    pub fn set(on: bool) -> Result<()> {
        if !on {
            return autostart::set_to(ENTRY, false, Path::new(""));
        }
        let wanted = preferred();
        // A translocated copy's path is gone after a restart. Always None
        // off macOS.
        anyhow::ensure!(
            !is_this_copy(&wanted) || crate::install::translocated().is_none(),
            "Move DeskVNC Support to Applications first, so it can start when you sign in"
        );
        autostart::set_to(ENTRY, true, &wanted)
    }
    /// Point an entry that exists at the preferred copy, when it starts any
    /// other or one that is gone. `Ok(true)` when it was rewritten. Needs no
    /// administrator, so this runs whenever the app starts in the person's
    /// session and after the service is installed or updated.
    pub fn repair() -> Result<bool> {
        let wanted = preferred();
        if is_this_copy(&wanted) && crate::install::translocated().is_some() {
            return Ok(false);
        }
        let repaired = autostart::repair(ENTRY, &wanted)?;
        if repaired && let Ok(dir) = boundary_provision::platform::data_dir() {
            crate::journal::note(
                &dir,
                "unattended.log",
                &format!("pointed the sign in entry at {}", wanted.display()),
            );
        }
        Ok(repaired)
    }
    fn is_this_copy(path: &Path) -> bool {
        std::env::current_exe().is_ok_and(|exe| autostart::same_path(&exe, path))
    }

    /// The copy the entry should start: the one the service runs, else the
    /// person's own installed copy, else this one.
    pub fn preferred() -> PathBuf {
        let current = std::env::current_exe().unwrap_or_default();
        autostart::choose(&installed_copies(), &current, Path::is_file)
    }

    /// The installed copies, most preferred first.
    pub fn installed_copies() -> Vec<PathBuf> {
        boundary_provision::instance::support_copies()
    }
}

#[cfg(test)]
mod tests {
    use super::{Ask, after_connect, answer, label, remember_choice, show_login_notice};

    /// The field report: tools allowed on the sharing screen after the
    /// helper was paired were taken back after a restart, because the tick
    /// changed the session alone. It is kept in the helper's entry now, and
    /// read back from the file as a restarted app reads it.
    #[test]
    fn tools_allowed_during_a_session_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("tools-restart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("access.json");
        let id = boundary_session::unattended::SecretKey::generate()
            .public()
            .to_string();
        let mut access = Access::default();
        access.enabled = true;
        // Paired while tools were still off.
        access.trust(&id, "Sam", true).unwrap();
        access.save(&path).unwrap();
        // The person ticks the helper's tools on the sharing screen.
        let mut p = access.helpers[0].permissions();
        remember_choice(&mut p, Some(true), None);
        access.helpers[0].set_permissions(p);
        access.save(&path).unwrap();
        // A restart: everything is read from the file again.
        let after = Access::load(&path).unwrap();
        let helper = &after.helpers[0];
        assert!(helper.tools, "the tick did not survive");
        assert!(!helper.clipboard, "nothing else changed");
        assert!(after.computer.tools);
        // Taken away again the same way, and that holds too.
        let mut p = helper.permissions();
        remember_choice(&mut p, Some(false), Some(true));
        let mut after = after.clone();
        after.helpers[0].set_permissions(p);
        after.save(&path).unwrap();
        let again = Access::load(&path).unwrap();
        assert!(!again.helpers[0].tools && again.helpers[0].clipboard);
        let _ = std::fs::remove_dir_all(&dir);
    }
    use boundary_session::{
        Approval,
        unattended::{Access, Helper},
    };

    fn knock(clipboard: bool) -> Ask {
        Ask {
            name: "Sam".into(),
            peer: "peer".into(),
            tools: false,
            allow_tools: false,
            clipboard,
            allow_clipboard: false,
            pair: false,
            answer: super::Reply::Local(tokio::sync::oneshot::channel().0),
        }
    }

    #[test]
    fn a_question_from_the_service_is_open_while_it_waits() {
        let reply = super::Reply::Service(7);
        assert!(!reply.closed(&[3, 7]));
        // Answered elsewhere, or the helper left: the window goes.
        assert!(reply.closed(&[3]));
        assert!(reply.closed(&[]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_off_the_screen_hands_over() {
        assert!(super::locked_hint("LockedHint=yes\n"));
        assert!(!super::locked_hint("LockedHint=no\n"));
        assert!(!super::locked_hint(""));
    }

    #[test]
    fn a_helper_asking_by_id_sees_nothing_copied_unless_the_person_ticks_it() {
        let mut ask = knock(true);
        assert!(!answer(&ask, Approval::Control).clipboard);
        ask.allow_clipboard = true;
        assert!(answer(&ask, Approval::View).clipboard);
        assert!(!answer(&ask, Approval::Deny).clipboard);
        let mut old = knock(false);
        old.allow_clipboard = true;
        assert!(!answer(&old, Approval::Control).clipboard);
    }

    struct Fake;
    impl boundary_session::Desktop for Fake {
        fn capture(&mut self) -> anyhow::Result<boundary_session::Frame> {
            Ok(boundary_session::Frame {
                width: 2,
                height: 2,
                rgba: vec![200; 16],
            })
        }
        fn input(&mut self, _: boundary_session::Input) -> anyhow::Result<()> {
            Ok(())
        }
        fn release(&mut self) {}
        fn has_clipboard(&self) -> bool {
            true
        }
    }

    /// Whether a paired helper allowed to see what is copied, connecting as
    /// this app does, is let see it by a listener at the sign in screen
    /// (`login`) or in a signed in session.
    async fn sees_copies(login: bool) -> bool {
        use boundary_session::unattended::{self as u, Notice};
        let dir = std::env::temp_dir().join(format!(
            "support-clipboard-{}-{login}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let machine = u::load_or_create_key(&dir.join("machine.key")).unwrap();
        let friend = u::load_or_create_key(&dir.join("friend.key")).unwrap();
        let access_path = dir.join("access.json");
        let mut access = Access::default();
        access.enabled = true;
        let id = friend.public().to_string();
        access.trust(&id, "Friend", true).unwrap();
        access.allow_clipboard(&id, true);
        access.save(&access_path).unwrap();
        let local = boundary_session::HostOptions {
            relay: false,
            relay_url: None,
            bind_ip: None,
        };
        let desktop = || Ok(Box::new(Fake) as Box<dyn boundary_session::Desktop>);
        let mut listener = if login {
            u::listen_at_login(local.clone(), machine, access_path, desktop)
        } else {
            u::listen(local.clone(), machine, access_path, desktop)
        };
        let address = loop {
            match listener.notices.recv().await {
                Some(Notice::Ready { address, .. }) => break address,
                Some(Notice::Finished(result)) => panic!("listener ended: {result:?}"),
                _ => {}
            }
        };
        let _helper = u::connect_to_with(
            Ok(address),
            "Friend".into(),
            None,
            friend,
            local,
            crate::abilities(),
        );
        let seen = loop {
            match listener.notices.recv().await {
                Some(Notice::Connected { session, .. }) => break session.clipboard_read_allowed(),
                Some(Notice::Refused { reason, .. }) => panic!("refused: {reason}"),
                Some(Notice::Finished(result)) => panic!("listener ended: {result:?}"),
                _ => {}
            }
        };
        let _ = std::fs::remove_dir_all(&dir);
        seen
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_sign_in_screen_never_shows_a_helper_what_is_copied() {
        // On Windows a listener on the machine's own addresses raises a
        // firewall prompt for each test build, as boundary-session's own
        // unattended tests note.
        if cfg!(windows) && std::env::var_os("BOUNDARY_LAN_TESTS").is_none() {
            return;
        }
        let wait = std::time::Duration::from_secs(60);
        // The same helper, with the same saved setting, sees copies once
        // somebody has signed in, so the check below is not empty.
        let signed_in = tokio::time::timeout(wait, sees_copies(false))
            .await
            .expect("timed out");
        assert!(signed_in, "the person allowed it for this helper");
        let at_login = tokio::time::timeout(wait, sees_copies(true))
            .await
            .expect("timed out");
        assert!(
            !at_login,
            "nobody signed in is there to copy anything for them"
        );
    }

    #[test]
    fn saved_helpers_do_not_see_what_is_copied_until_the_person_says_so() {
        // An access file written before the setting existed.
        let old: Access = serde_json::from_str(
            r#"{"enabled":true,"helpers":[{"id":"x","name":"Sam","control":true,"tools":true,"added":1}]}"#,
        )
        .unwrap();
        assert!(!old.helpers[0].clipboard);
        // A helper paired now starts with it off too.
        let mut access = Access::default();
        let id = boundary_session::unattended::machine_id(
            &boundary_session::unattended::SecretKey::generate(),
        );
        access.trust(&id, "Sam", true).unwrap();
        let Helper { clipboard, .. } = &access.helpers[0];
        assert!(!clipboard);
        assert!(access.allow_clipboard(&id, true));
        assert!(access.helpers[0].clipboard);
    }

    #[test]
    fn a_helper_coming_back_clears_the_news_of_their_last_session_ending() {
        // What the listener said when the helper's link went quiet.
        let ended = "Drive helper's session ended: Helper stopped responding: deadline has elapsed";
        assert_eq!(
            after_connect(ended, "Drive helper").as_deref(),
            Some("Drive helper connected again")
        );
        // Anything else, or another helper's session, stays as it was.
        assert_eq!(after_connect(ended, "Sam"), None);
        assert_eq!(
            after_connect(
                "Port 5940 is taken, so helpers must connect by machine ID",
                "Drive helper"
            ),
            None
        );
        assert_eq!(after_connect("", "Drive helper"), None);
    }

    #[test]
    fn the_sign_in_screen_notice_shows_only_while_the_copy_is_missing() {
        // Unattended on and no copy at the sign in screen: offer it.
        assert!(show_login_notice(true, true, false, false, false));
        // The copy is there, or the person said Not now: say nothing.
        assert!(!show_login_notice(true, true, true, false, false));
        assert!(!show_login_notice(true, true, false, true, false));
        // Unattended off, a platform with no sign in screen copy, or the
        // administrator prompt already open: nothing to offer.
        assert!(!show_login_notice(true, false, false, false, false));
        assert!(!show_login_notice(false, true, false, false, false));
        assert!(!show_login_notice(true, true, false, false, true));
    }

    #[test]
    fn another_copy_answering_is_not_shown_as_starting() {
        // DeskVNC, or the copy at the sign in screen, holds the claim, so
        // this app never listens. It used to say Starting for as long as
        // that copy ran, which read as stuck.
        assert_eq!(label(true, false, true), "On, answered by DeskVNC");
        assert_eq!(label(true, false, false), "Starting");
        assert_eq!(label(true, true, false), "On");
        assert_eq!(label(false, false, false), "Off");
    }
}
