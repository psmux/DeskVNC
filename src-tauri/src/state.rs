//! Shared application state managed by Tauri (PRD/01 §6).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use vnc_core::{ProtocolDriver, ProtocolKind, SessionHandle, SessionState, VncDriver};

use crate::agent::AgentPlane;
use crate::thumbnail::ThumbnailPolicy;

/// Global app state, `app.manage`d in `lib.rs::run`.
pub struct AppState {
    pub store: Arc<vnc_store::Store>,
    pub credentials: Arc<vnc_store::CredentialStore>,
    pub sessions: Arc<Mutex<HashMap<String, SessionEntry>>>,
    pub discovery: Arc<DiscoveryState>,
    /// Credentials the user asked to remember, keyed by session id, held in
    /// memory ONLY until that session proves them (for VNC, a security
    /// result of OK; otherwise `Connected`).
    pub pending_credentials: Arc<Mutex<HashMap<String, PendingCredentialSave>>>,
    /// The credential each live session last signed in with, typed at its
    /// prompt, keyed by session id, whether or not "Remember" was ticked.
    ///
    /// Memory only, for the life of the session. It exists so a session that
    /// was opened without a saved host can be saved as one afterwards with
    /// the password it is already using (`bind_session_to_host`). Only a
    /// credential the server has accepted can ever be written from here: the
    /// entry is marked proven at the same point `pending_credentials` would
    /// be written, and an unproven one is dropped when its attempt fails.
    pub used_credentials: Arc<Mutex<HashMap<String, UsedCredential>>>,
    /// The user name last typed at a credential prompt for each machine, kept
    /// for the life of the app whether or not that connection went on to
    /// work. An RDP domain rides along in the `DOMAIN\user` form the wire
    /// already uses (see `qualified_username`).
    ///
    /// A user name is not a secret, and dropping it with the failed attempt
    /// is what made a retry cost the whole form again (issue #9). It only
    /// ever prefills the next prompt: `connect_session` applies it only when
    /// no stored password is about to be sent, so it never travels with a
    /// password it was not typed beside. Never written to disk; the keychain
    /// still gets only what a server has proved.
    pub typed_usernames: Arc<Mutex<HashMap<MachineKey, String>>>,
    /// The credential prompt a session is currently blocked on, keyed by
    /// session id.
    ///
    /// Tauri events are fire-and-forget: anything emitted before the session
    /// window's `listen()` registration completes is dropped, and the handshake
    /// can reach the auth prompt in milliseconds on a LAN host. Recording the
    /// outstanding request lets the frontend ask for it after subscribing
    /// (`pending_credential_request`) instead of waiting forever for an event
    /// that already went past. Cleared as soon as it is answered or the session
    /// leaves the authenticating state. Contains no secrets, only the
    /// *question* (method, kind, attempt), never an answer.
    pub pending_prompts: Arc<Mutex<HashMap<String, vnc_core::CredentialRequest>>>,
    /// Session windows that have been created but whose webview has not called
    /// `connect_session` yet, keyed by session id.
    ///
    /// One-window-per-machine is decided from `sessions`, but that map is only
    /// populated once the new window's webview has booted and connected, /// hundreds of milliseconds later. Two connect gestures inside that gap
    /// would each see an empty registry and open a window. This records the
    /// intent the moment the window is built, so the second gesture finds it.
    pub opening_windows: Arc<Mutex<HashMap<String, PendingWindow>>>,
    /// The protocols this build can speak. `connect_session` dispatches
    /// through it rather than calling one protocol's spawn directly.
    pub protocols: Arc<ProtocolRegistry>,
    /// The agent plane's shell side state: the `dvvp.v1` socket while it is
    /// switched on, and who is attached to which session.
    ///
    /// Constructed always and started never, unless the setting says so. An
    /// `AgentPlane` that has not been started holds two empty maps and owns no
    /// file descriptor, which is what makes "off" cost nothing (`AGENT_BRIEF`
    /// D2, `00 R40`).
    pub agent: Arc<AgentPlane>,
}

/// A session window that exists but has not registered a session yet.
pub struct PendingWindow {
    pub key: MachineKey,
    pub window_label: String,
    pub opened_at: Instant,
}

/// Identity of "the same machine" for session de-duplication.
///
/// A saved profile wins over the endpoint, so renaming or re-addressing a host
/// keeps its identity, and two tiles that happen to point at the same address
/// stay distinct if they are distinct profiles. Ad-hoc connects (Nearby band,
/// quick connect) have no profile, so they fall back to the endpoint, which is
/// also what makes two Nearby tiles for one machine collapse onto one window.
///
/// The endpoint variant carries the protocol as well as the address and the
/// port. Two protocols on one box normally use different ports, so the key
/// was already unique in practice, but "in practice" was doing load bearing
/// work in a de-duplication rule: somebody who has genuinely put RDP on 5900
/// would otherwise have their VNC window focused instead of getting a
/// connection (PRDRDP/07 §4.12). `Profile` needs no protocol, a profile
/// already carries one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MachineKey {
    Profile(String),
    Endpoint {
        protocol: ProtocolKind,
        address: String,
        port: u16,
    },
}

impl MachineKey {
    pub fn new(protocol: ProtocolKind, profile_id: Option<&str>, address: &str, port: u16) -> Self {
        match profile_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => MachineKey::Profile(id.to_string()),
            None => MachineKey::Endpoint {
                protocol,
                address: normalize_address(address),
                port,
            },
        }
    }
}

/// Host names are case-insensitive and mDNS hands out fully-qualified names
/// with a trailing dot; neither should split one machine into two.
///
/// Delegated to the store so that "the same machine" means the same thing to
/// the live-session registry and to the host library: a quick connect that
/// adopts its endpoint as a host (see `Store::adopt_endpoint`) is matched
/// against saved hosts by this exact rule.
fn normalize_address(address: &str) -> String {
    vnc_store::normalize_address(address)
}

/// An already-open session window that a repeat connect should focus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingWindow {
    pub session_id: String,
    pub window_label: String,
}

/// How long a just-built window counts as "this machine is already opening".
///
/// Only bridges the gap between building the window and its webview calling
/// `connect_session`; after that the live-session lookup takes over. Kept short
/// so a window that never manages to connect can't block a retry forever.
pub const OPENING_GRACE: std::time::Duration = std::time::Duration::from_secs(15);

/// A "remember this password" intent that has not been earned yet.
///
/// SECURITY INVARIANT (PRD/10 §3.4): a password is never written to the
/// keychain until the server has actually accepted it. This lives in memory
/// between `provide_credentials` and the state that proves it (`Negotiating`
/// for VNC, which follows a security result of OK, otherwise `Connected`),
/// and is dropped
/// without a write on cancel, failure or disconnect. `Debug` is hand-written
/// so the secret can never leak into a log line or a crash report.
#[derive(Clone)]
pub struct PendingCredentialSave {
    /// Which protocol proved this credential, so the merge knows which
    /// fields of the blob it belongs in.
    pub protocol: ProtocolKind,
    pub username: Option<String>,
    /// Logon domain. `None` on every VNC path, and on an RDP logon with a
    /// local account or a UPN in `username`.
    pub domain: Option<String>,
    pub password: String,
}

impl std::fmt::Debug for PendingCredentialSave {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingCredentialSave")
            .field("protocol", &self.protocol)
            .field("username", &self.username)
            // Printed rather than redacted: a wrong or missing domain is the
            // commonest reason an NLA logon is refused, and a support log
            // that hides it hides the answer. It is configuration, not a
            // secret; the password below is the secret.
            .field("domain", &self.domain)
            .field("password", &"***")
            .finish()
    }
}

impl PendingCredentialSave {
    /// Map onto the at-rest blob, dispatching on the protocol that proved it.
    ///
    /// The per protocol rules live on [`vnc_store::StoredCredentials`]
    /// (`set_rdp_identity`, `set_vnc_credential`) rather than here, so the
    /// dialog write and the post-connect write cannot disagree about which
    /// fields belong to which protocol. Any other field already stored for
    /// the host (an SSH passphrase, the other protocol's password) is
    /// preserved by merging into `existing`.
    pub fn merge_into(
        &self,
        existing: Option<vnc_store::StoredCredentials>,
    ) -> vnc_store::StoredCredentials {
        let mut creds = existing.unwrap_or_default();
        match self.protocol {
            ProtocolKind::Rdp => creds.set_rdp_identity(
                self.username.as_deref(),
                self.domain.as_deref(),
                &self.password,
            ),
            // `ProtocolKind` is `#[non_exhaustive]`, and VNC is the shape
            // every protocol this build does not know about would be stored
            // as today, which is the safe reading of "some password".
            _ => creds.set_vnc_credential(self.username.as_deref(), &self.password),
        }
        creds
    }
}

/// A credential a session signed in with, see [`AppState::used_credentials`].
#[derive(Clone, Debug)]
pub struct UsedCredential {
    /// What was typed. `Debug` on this type never prints the password.
    pub credential: PendingCredentialSave,
    /// "Remember" was ticked when it was typed.
    pub remember: bool,
    /// The server accepted it. Nothing unproven is ever written.
    pub proven: bool,
}

/// The protocols this build can speak, one driver each.
///
/// Adding a protocol is one line in [`ProtocolRegistry::new`] plus the crate
/// that implements [`ProtocolDriver`] (PRDRDP/02 §4.4). A lookup for a
/// protocol that is not built in returns `None`, so the caller reports it
/// rather than panicking.
pub struct ProtocolRegistry {
    pub boundary: Arc<boundary_driver::BoundaryDriver>,
    drivers: Vec<Arc<dyn ProtocolDriver>>,
}

impl ProtocolRegistry {
    pub fn new(host_keys: Arc<Mutex<ssh_transport::HostKeyStore>>) -> Self {
        let boundary = Arc::new(boundary_driver::BoundaryDriver::default());
        // The window's renderer and the agent's mirror both stretch a picture
        // of video into the part of the screen it covers.
        boundary.set_video_area(true);
        Self {
            boundary: boundary.clone(),
            drivers: vec![
                boundary,
                Arc::new(VncDriver::new()),
                Arc::new(rdp_core::RdpDriver::new()),
                // SSH is the only driver that needs anything from the shell
                // to construct: its trust decision reads the shared pin
                // store, so it cannot make its own.
                Arc::new(ssh_core::SshDriver::new(host_keys)),
            ],
        }
    }

    pub fn get(&self, kind: ProtocolKind) -> Option<&Arc<dyn ProtocolDriver>> {
        self.drivers.iter().find(|d| d.kind() == kind)
    }
}

// No `Default`: the registry cannot be built without the shared host-key pin
// store, and inventing an empty one here would give the SSH driver a private
// store that trusts nothing the user already trusted.

/// A live VNC session known to the shell.
pub struct SessionEntry {
    pub handle: SessionHandle,
    /// Label of the window whose channel receives this session's frames and
    /// whose webview receives `session://event` control events.
    pub window_label: String,
    /// Saved host profile backing this session, if any (ad-hoc connects have
    /// none).
    pub profile_id: Option<String>,
    /// Remote endpoint, needed to persist (host, port)-keyed TOFU cert pins.
    pub address: String,
    pub port: u16,
    pub started_at: Instant,
    /// Debounce state for `capture_thumbnail` (PRD/03 §3.1). Session-scoped,
    /// so every new connection starts with a clean budget.
    pub thumbnails: ThumbnailPolicy,
    /// Button mask of the most recent pointer event `send_input` looked at for
    /// this session, `-1` meaning none yet. Lets `send_input` tell a
    /// motion-only pointer event (safe to shed under backpressure) apart from
    /// one that changes button state (must never be dropped), see
    /// `commands::session::send_input`.
    pub last_pointer_mask: Arc<std::sync::atomic::AtomicI32>,
    /// What the shell has heard about this session that it used to forward and
    /// forget (see [`SessionFacts`]).
    pub facts: Arc<Mutex<SessionFacts>>,
    /// Bytes of framebuffer messages the webview has said it received. The
    /// forwarding task compares it with what it sent, so a webview that has
    /// stopped taking frames stops being sent them (see `forward_events`).
    pub delivered: Arc<std::sync::atomic::AtomicU64>,
}

/// The two facts about a live session the shell now keeps rather than only
/// forwarding.
///
/// Both used to be write only: `forward_events` turned a `StateChanged` into a
/// `session://event` and a `DesktopResize` into a binary frame, and the
/// authoritative copy of each lived in a webview. That is fine while the only
/// consumer is a window, and it is not fine for the agent plane, which has no
/// window: `agent-plane` refuses an intent against a limb that is not
/// `Connected` with the retry time in the refusal (`02 §6.1`), and it bounds
/// every coordinate against the framebuffer size (`00 R10`). Without these two
/// the plane would refuse everything with `NOT_READY` and bound every click
/// against a zero sized screen, which is the design working and the design
/// being unusable.
///
/// Kept behind the entry's own lock rather than on `AppState`, so a session
/// that ends takes its facts with it.
#[derive(Debug, Clone)]
pub struct SessionFacts {
    /// Whether a newly saved session has already claimed its connection count.
    pub saved_connection_counted: bool,
    /// The last lifecycle state this session reported.
    pub state: SessionState,
    /// Framebuffer pixels for a desktop session. `None` until the first
    /// `DesktopResize`, which for VNC and RDP arrives as part of connecting.
    ///
    /// A terminal session never sets it: the shell learns a PTY's geometry
    /// only from the webview's own `ssh_resize`, so the honest answer here is
    /// "not known", and a limb with `Grounding::Cells` carries no coordinate
    /// for the size to bound anyway.
    pub size: Option<(u16, u16)>,
    /// A Boundary session only: the computer's displays and the one shown, as
    /// the window was told (`boundary-displays`). `None` from a computer that
    /// offers no choice, and while the link is down. Kept so a window that
    /// started listening after it was said can ask.
    pub displays: Option<serde_json::Value>,
    /// The ID of the display last shown, to tell a switch from a list that
    /// changed in some other way.
    pub display: Option<u32>,
    /// A Boundary session only: whether the person at that computer lets the
    /// helper's tools run commands and copy files. It is also the consent an
    /// agent needs to attach to the session, because the person agreed to a
    /// helper and not, until they say so, to that helper's agents.
    pub tools: bool,
    /// A Boundary session only: whether the person at that computer lets the
    /// helper use the mouse and keyboard. `None` until the computer has said.
    /// Kept so a window that started listening after it was said can ask.
    pub control: Option<bool>,
    /// The last text the remote machine put on its clipboard, as the session
    /// reported it (`SessionEvent::ClipboardText`), and when. `None` until the
    /// machine has sent one. Kept for the agent plane's `clipboard.read`: the
    /// webview gets the same event, and an agent has no webview.
    pub remote_clipboard: Option<RemoteClipboard>,
    /// A Boundary session only: what the computer lets this helper do with
    /// its clipboard, as it last said. `None` from a computer that never
    /// said, which is every support app older than clipboard over Boundary,
    /// and then both directions stay off.
    pub clipboard: Option<ClipboardRights>,
    /// A Boundary session only: why the computer says typing and clicks are
    /// not reaching its desktop now, such as a window that runs as
    /// administrator in front. `None` while they are. An agent's input is
    /// refused with this reason rather than dropped without a word.
    pub input_trouble: Option<String>,
    /// An RDP session only: a Server Redirection sent it on from the address
    /// the person dialled to another machine (or another session behind the
    /// same address). From then on the certificate it meets is the target's,
    /// and `trust_certificate` must not store that key as the pin of the
    /// dialled address, where it would make the next connection to the
    /// broker report a changed identity (issue #111).
    pub redirected: bool,
}

/// What a Boundary computer lets the helper do with its clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClipboardRights {
    /// Text sent from here goes onto that computer's clipboard.
    pub write: bool,
    /// What the person there copies is sent here.
    pub read: bool,
}

impl SessionFacts {
    /// May text be put on this session's remote clipboard? Always for a
    /// protocol that carries a clipboard of its own; for Boundary, only while
    /// the computer said so.
    pub fn clipboard_writable(&self, kind: remote_core::ProtocolKind) -> bool {
        kind != remote_core::ProtocolKind::Boundary || self.clipboard.is_some_and(|c| c.write)
    }
    /// May this session's remote clipboard be read? The same rule as
    /// [`SessionFacts::clipboard_writable`], with the person's read tick.
    pub fn clipboard_readable(&self, kind: remote_core::ProtocolKind) -> bool {
        kind != remote_core::ProtocolKind::Boundary || self.clipboard.is_some_and(|c| c.read)
    }
}

/// Text that came from a remote machine's clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteClipboard {
    pub text: String,
    /// Counts every arrival on this session, so a reader can tell text that
    /// came after it asked from text that was already there.
    pub seq: u64,
    pub at: std::time::Instant,
}

impl Default for SessionFacts {
    fn default() -> Self {
        // `Idle` rather than `Connected`: the plane has been told nothing, and
        // a caller that never reports a state must get every intent refused
        // rather than have the plane assume a machine is there.
        SessionFacts {
            saved_connection_counted: false,
            state: SessionState::Idle,
            size: None,
            displays: None,
            display: None,
            tools: false,
            control: None,
            remote_clipboard: None,
            clipboard: None,
            input_trouble: None,
            redirected: false,
        }
    }
}

impl SessionEntry {
    /// Which protocol this session speaks.
    ///
    /// Read off the handle rather than stored a second time on the entry:
    /// `SessionHandle::kind` is set by the driver that spawned the task, so
    /// the two can never disagree.
    pub fn protocol(&self) -> ProtocolKind {
        self.handle.kind
    }

    /// Which machine this session is talking to (see [`MachineKey`]).
    pub fn machine_key(&self) -> MachineKey {
        MachineKey::new(
            self.protocol(),
            self.profile_id.as_deref(),
            &self.address,
            self.port,
        )
    }

    /// Is this session still worth focusing?
    ///
    /// Entries are removed by the event-forwarding task when the session's
    /// event stream ends, which happens *after* the session is gone, so the
    /// registry briefly holds corpses. A cancelled token or a closed command
    /// channel both mean "this one is on its way out"; treating it as live
    /// would focus a dead window instead of connecting, i.e. a lockout.
    pub fn is_live(&self) -> bool {
        !self.handle.cancel.is_cancelled() && !self.handle.commands.is_closed()
    }
}

/// The live session for `key`, if there is one whose window still exists.
///
/// `window_exists` is injected rather than looked up here so the rule stays
/// testable without a running Tauri app. When several sessions match (the
/// user has opted into multiple windows per machine and is now connecting
/// with the setting back off) the most recent one is focused.
pub fn find_live_session(
    sessions: &HashMap<String, SessionEntry>,
    key: &MachineKey,
    window_exists: &dyn Fn(&str) -> bool,
) -> Option<ExistingWindow> {
    sessions
        .iter()
        .filter(|(_, entry)| {
            entry.machine_key() == *key && entry.is_live() && window_exists(&entry.window_label)
        })
        .max_by_key(|(id, entry)| (entry.started_at, (*id).clone()))
        .map(|(id, entry)| ExistingWindow {
            session_id: id.clone(),
            window_label: entry.window_label.clone(),
        })
}

/// The just-opened (not yet connected) window for `key`, if any.
///
/// Entries whose window has gone away, or that are older than
/// [`OPENING_GRACE`], are ignored, and pruned by
/// [`AppState::existing_window_for_machine`].
pub fn find_opening_window(
    opening: &HashMap<String, PendingWindow>,
    key: &MachineKey,
    now: Instant,
    window_exists: &dyn Fn(&str) -> bool,
) -> Option<ExistingWindow> {
    opening
        .iter()
        .filter(|(_, pending)| {
            pending.key == *key
                && now.saturating_duration_since(pending.opened_at) < OPENING_GRACE
                && window_exists(&pending.window_label)
        })
        .max_by_key(|(id, pending)| (pending.opened_at, (*id).clone()))
        .map(|(id, pending)| ExistingWindow {
            session_id: id.clone(),
            window_label: pending.window_label.clone(),
        })
}

/// The one mDNS browse, and the windows that have asked for it.
///
/// One browse serves the whole process on purpose: it feeds the single shared
/// `HostRegistry` that de-duplicates mDNS against the subnet scan (see
/// `commands::discovery::registry`), and a second browse would only be a second
/// copy of the same multicast traffic.
///
/// Every Library window nonetheless starts one on mount and stops one on
/// unmount (`ui/src/state/DiscoveryContext.tsx`). With a bare token that meant
/// the first window to close cancelled the browse the other window was still
/// showing, and the survivor was told nothing at all: its Nearby list simply
/// stopped changing, which reads as a quiet network rather than as a bug (B2).
/// The subscriber set is what makes "stop" mean "this window is done" instead
/// of "everybody is done".
#[derive(Default)]
struct BrowseState {
    cancel: Option<tokio_util::sync::CancellationToken>,
    subscribers: std::collections::HashSet<String>,
}

/// The subnet scan that currently owns the politeness budget, and enough about
/// it to name it to whoever asks for a second one.
struct RunningScan {
    /// Identifies this claim on the scan slot within the process. Deliberately
    /// not an IPC value: nothing on the `discovery://` channel carries it, and
    /// the command surface is unchanged by it.
    id: u64,
    cancel: tokio_util::sync::CancellationToken,
    /// The CIDR strings this scan was asked to cover. Empty means the caller
    /// left the choice to vnc-discovery's safe-interface list.
    subnets: Vec<String>,
    /// The window that started it, so a refusal points at something the user
    /// can go and look at.
    started_by: String,
    started_at: Instant,
}

impl RunningScan {
    /// What a second `scan_network` caller is told.
    ///
    /// It names the running scan (what it covers, which window started it, how
    /// long it has been going) rather than saying "busy", because the caller
    /// has to be able to choose between waiting for it and going to that window
    /// to stop it. An agent caller has the same choice to make and nothing but
    /// this string to make it from.
    fn already_running_error(&self, now: Instant) -> String {
        let covering = if self.subnets.is_empty() {
            "the local interfaces".to_string()
        } else {
            self.subnets.join(", ")
        };
        format!(
            "a network scan of {} started {}s ago by window \"{}\" is still running; wait for it to finish or stop it there",
            covering,
            now.saturating_duration_since(self.started_at).as_secs(),
            self.started_by,
        )
    }
}

/// Discovery machinery state: the one mDNS browse and the one subnet scan.
///
/// Both are process-wide, because both feed the one shared `HostRegistry`.
/// What B2 changed is what "process-wide" is allowed to do to a second caller:
/// it may make that caller wait, and it may tell that caller no, but it may not
/// take a running discovery away from the caller that started it without
/// telling anybody. Neither field is public any more for exactly that reason,
/// every path in and out goes through the methods below.
#[derive(Default)]
pub struct DiscoveryState {
    browse: Mutex<BrowseState>,
    scan: Mutex<Option<RunningScan>>,
    /// Source of [`RunningScan::id`].
    next_scan_id: std::sync::atomic::AtomicU64,
}

impl DiscoveryState {
    /// Register `window_label` as wanting the mDNS browse.
    ///
    /// `Some(token)` means this caller is the one that has to start the browse,
    /// and must run it under that token. `None` means a browse is already
    /// running and this window has joined it, which is what makes
    /// `start_discovery` idempotent.
    ///
    /// `window_exists` sweeps subscribers whose window went away without
    /// unsubscribing (a crash, or a close whose React cleanup never ran).
    /// Without the sweep a leaked label would hold the browse open for the life
    /// of the process. That is the direction this can afford to fail in; the
    /// opposite mistake is the bug being fixed.
    pub fn subscribe_browse(
        &self,
        window_label: &str,
        window_exists: &dyn Fn(&str) -> bool,
    ) -> Option<tokio_util::sync::CancellationToken> {
        let mut browse = self.browse.lock();
        browse.subscribers.retain(|label| window_exists(label));
        browse.subscribers.insert(window_label.to_string());
        if browse.cancel.is_some() {
            return None;
        }
        let cancel = tokio_util::sync::CancellationToken::new();
        browse.cancel = Some(cancel.clone());
        Some(cancel)
    }

    /// Drop `window_label`'s interest in the mDNS browse.
    ///
    /// Returns true when that was the last one and the browse really was
    /// cancelled, which is also the only moment the shared registry may be
    /// forgotten: clearing it while another window is still browsing would
    /// throw away the de-duplication state that window's tiles depend on.
    pub fn unsubscribe_browse(
        &self,
        window_label: &str,
        window_exists: &dyn Fn(&str) -> bool,
    ) -> bool {
        let mut browse = self.browse.lock();
        browse.subscribers.remove(window_label);
        browse.subscribers.retain(|label| window_exists(label));
        if !browse.subscribers.is_empty() {
            return false;
        }
        match browse.cancel.take() {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// Claim the one subnet scan for `window_label`, or be told what already
    /// holds it.
    ///
    /// `Err` names the scan in flight and leaves it running. The reasoning for
    /// refusing rather than running both is on
    /// [`crate::commands::discovery::scan_network`].
    pub fn begin_scan(
        &self,
        window_label: &str,
        subnets: &[String],
        now: Instant,
    ) -> Result<(u64, tokio_util::sync::CancellationToken), String> {
        let mut guard = self.scan.lock();
        if let Some(running) = guard.as_ref() {
            return Err(running.already_running_error(now));
        }
        let id = self
            .next_scan_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let cancel = tokio_util::sync::CancellationToken::new();
        *guard = Some(RunningScan {
            id,
            cancel: cancel.clone(),
            subnets: subnets.to_vec(),
            started_by: window_label.to_string(),
            started_at: now,
        });
        Ok((id, cancel))
    }

    /// Release the scan slot held by claim `id`.
    ///
    /// Matched on the id rather than cleared outright: [`Self::cancel_all`] may
    /// already have taken it on the exit path, and a finishing scan that
    /// cleared the slot regardless would give away a *later* scan's claim, so
    /// that later scan could then be cancelled by a third caller it never heard
    /// about. That is the same class of bug as B2 itself.
    pub fn finish_scan(&self, id: u64) {
        let mut guard = self.scan.lock();
        if guard.as_ref().is_some_and(|running| running.id == id) {
            *guard = None;
        }
    }

    /// Is a subnet scan running right now? Read by `stop_discovery`, which must
    /// not clear the shared registry out from under one.
    pub fn scan_is_running(&self) -> bool {
        self.scan.lock().is_some()
    }

    /// Tell the running subnet scan to stop. Returns false when none is running.
    ///
    /// The token is cancelled but the slot stays claimed. The scan task gives
    /// it back through [`Self::finish_scan`] once it has aborted its probes and
    /// sent its completion, which takes milliseconds. Releasing it here instead
    /// would let a new scan start while the old one was still unwinding, and
    /// the old one's `scan-complete` would then arrive in the middle of the new
    /// one and switch its progress off.
    ///
    /// Any window may stop the scan, not only the one that started it. The
    /// refusal a second caller gets tells the person a scan is running, and
    /// stopping it should not need a trip to another window.
    pub fn stop_scan(&self) -> bool {
        match self.scan.lock().as_ref() {
            Some(running) => {
                running.cancel.cancel();
                true
            }
            None => false,
        }
    }

    /// Stop the scan `window_label` started, if it is still running. Called
    /// when that window goes away, since nothing would be left to show the
    /// scan's progress or to stop it.
    pub fn stop_scan_started_by(&self, window_label: &str) -> bool {
        match self.scan.lock().as_ref() {
            Some(running) if running.started_by == window_label => {
                running.cancel.cancel();
                true
            }
            _ => false,
        }
    }

    /// Cancel everything (app exit).
    ///
    /// Still the blunt instrument it was, and it has to be: `lib.rs` calls it
    /// from the exit handler, where there is no caller left to be polite to.
    /// The subscriber set is emptied along with the browse so a stale label
    /// cannot outlive the token it was holding open.
    pub fn cancel_all(&self) {
        {
            let mut browse = self.browse.lock();
            browse.subscribers.clear();
            if let Some(token) = browse.cancel.take() {
                token.cancel();
            }
        }
        if let Some(running) = self.scan.lock().take() {
            running.cancel.cancel();
        }
    }
}

impl AppState {
    /// `host_keys` is the app's single SSH host-key pin store, owned by
    /// `FilesState` and shared here so the SSH protocol driver verifies
    /// against the same pins as the Files panel and the RFB tunnel. Trusting
    /// a machine once has to cover all three; a second store would prompt the
    /// user again the first time they opened a terminal on a host they had
    /// already trusted.
    pub fn new(
        store: Arc<vnc_store::Store>,
        credentials: Arc<vnc_store::CredentialStore>,
        host_keys: Arc<Mutex<ssh_transport::HostKeyStore>>,
    ) -> Self {
        Self {
            store,
            credentials,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            discovery: Arc::new(DiscoveryState::default()),
            pending_credentials: Arc::new(Mutex::new(HashMap::new())),
            used_credentials: Arc::new(Mutex::new(HashMap::new())),
            typed_usernames: Arc::new(Mutex::new(HashMap::new())),
            pending_prompts: Arc::new(Mutex::new(HashMap::new())),
            opening_windows: Arc::new(Mutex::new(HashMap::new())),
            protocols: Arc::new(ProtocolRegistry::new(host_keys)),
            agent: Arc::new(AgentPlane::default()),
        }
    }

    /// The window a repeat connect to `key` should focus instead of opening a
    /// second one, if there is one.
    ///
    /// Live sessions win; a window that was built moments ago but has not
    /// connected yet is the fallback (a double-click fires two connects well
    /// inside that gap). `window_exists` lets a closed window fall through to
    /// "just connect", as does a session that is already unwinding.
    pub fn existing_window_for_machine(
        &self,
        key: &MachineKey,
        now: Instant,
        window_exists: &dyn Fn(&str) -> bool,
    ) -> Option<ExistingWindow> {
        if let Some(found) = find_live_session(&self.sessions.lock(), key, window_exists) {
            return Some(found);
        }
        let mut opening = self.opening_windows.lock();
        // Prune first: a window that has gone away must never be focused, and
        // this is the only place the map is swept.
        opening.retain(|_, pending| {
            now.saturating_duration_since(pending.opened_at) < OPENING_GRACE
                && window_exists(&pending.window_label)
        });
        find_opening_window(&opening, key, now, window_exists)
    }

    /// Record a session window that has just been built (see
    /// [`AppState::opening_windows`]).
    pub fn note_opening_window(&self, session_id: &str, key: MachineKey, window_label: String) {
        self.opening_windows.lock().insert(
            session_id.to_string(),
            PendingWindow {
                key,
                window_label,
                opened_at: Instant::now(),
            },
        );
    }

    /// Clone the command sender for a session, or a user-facing error.
    pub fn command_sender(
        &self,
        session_id: &str,
    ) -> Result<tokio::sync::mpsc::Sender<vnc_core::ClientCommand>, String> {
        self.sessions
            .lock()
            .get(session_id)
            .map(|e| e.handle.commands.clone())
            .ok_or_else(|| format!("unknown session: {session_id}"))
    }

    /// Clone the command sender for a session together with its shared
    /// last-pointer-button-mask cell (see [`SessionEntry::last_pointer_mask`]),
    /// or a user-facing error.
    pub fn command_channel(
        &self,
        session_id: &str,
    ) -> Result<
        (
            tokio::sync::mpsc::Sender<vnc_core::ClientCommand>,
            Arc<std::sync::atomic::AtomicI32>,
        ),
        String,
    > {
        self.sessions
            .lock()
            .get(session_id)
            .map(|e| (e.handle.commands.clone(), e.last_pointer_mask.clone()))
            .ok_or_else(|| format!("unknown session: {session_id}"))
    }

    /// Claim the right to store a thumbnail for a session right now, returning
    /// the host profile it belongs to.
    ///
    /// `None` is the normal "do nothing" answer for an unknown session, an
    /// ad-hoc session (nothing to attach the image to) or a capture that
    /// arrived inside the debounce window, see
    /// [`crate::thumbnail::ThumbnailPolicy`].
    pub fn claim_thumbnail(&self, session_id: &str, now: Instant) -> Option<String> {
        let mut sessions = self.sessions.lock();
        let entry = sessions.get_mut(session_id)?;
        let profile_id = entry.profile_id.clone();
        let address = entry.address.clone();
        let port = entry.port;
        entry
            .thumbnails
            .claim(profile_id.as_deref(), Some((address.as_str(), port)), now)
    }

    /// Cancel every session bound to `window_label` (session window closing).
    pub fn shutdown_sessions_for_window(&self, window_label: &str) {
        // A window that never got as far as connecting still has an "opening"
        // entry; closing it must free the machine for the next connect.
        self.opening_windows
            .lock()
            .retain(|_, pending| pending.window_label != window_label);
        let sessions = self.sessions.lock();
        for (id, entry) in sessions.iter() {
            if entry.window_label == window_label {
                tracing::info!(session = %id, window = %window_label, "shutting down session (window closed)");
                entry.handle.shutdown();
            }
        }
        // Entries are removed by each session's event-forwarding task when its
        // event stream ends, so state and UI notification stay consistent.
    }

    /// Cancel every session (app exit).
    pub fn shutdown_all_sessions(&self) {
        let sessions = self.sessions.lock();
        for (id, entry) in sessions.iter() {
            tracing::info!(session = %id, "shutting down session (app exit)");
            entry.handle.shutdown();
        }
    }
}

/// B2: one browse and one scan serve the whole process, and neither may be
/// taken away from the caller that started it without that caller hearing about
/// it. Every one of these is a test for something that used to happen silently.
#[cfg(test)]
mod discovery_state_tests {
    use super::*;

    const ALL_WINDOWS_EXIST: &dyn Fn(&str) -> bool = &|_: &str| true;

    /// The reported bug. The second caller is refused, the first caller's scan
    /// survives, and the refusal names the scan holding the slot: an agent
    /// caller has no screen to look at and nothing but this string to act on.
    #[test]
    fn a_second_scan_is_refused_by_name_and_leaves_the_first_running() {
        let state = DiscoveryState::default();
        let now = Instant::now();
        let (_, first) = state
            .begin_scan("main", &["192.168.1.0/24".to_string()], now)
            .expect("nothing is scanning yet");

        let refused = state
            .begin_scan("library-2", &["10.0.0.0/24".to_string()], now)
            .expect_err("one scan at a time");

        assert!(
            refused.contains("192.168.1.0/24"),
            "the refusal must name what is running: {refused}"
        );
        assert!(
            refused.contains("main"),
            "…and which window is running it: {refused}"
        );
        assert!(
            !first.is_cancelled(),
            "the running scan must survive a second request"
        );
        assert!(state.scan_is_running());
    }

    /// `subnets` is optional at the IPC edge, and "whatever vnc-discovery deems
    /// safe" still has to read as something in the refusal.
    #[test]
    fn a_scan_of_the_default_interfaces_is_still_named_in_the_refusal() {
        let state = DiscoveryState::default();
        let now = Instant::now();
        state.begin_scan("main", &[], now).unwrap();
        let refused = state.begin_scan("library-2", &[], now).unwrap_err();
        assert!(refused.contains("local interfaces"), "{refused}");
    }

    /// The slot is released by the scan that holds it and by no other. A
    /// completion that cleared the slot outright would hand a newer scan's
    /// claim away, and that newer scan could then be cancelled by a third
    /// caller it never heard about, which is B2 again one turn later.
    #[test]
    fn a_finished_scan_releases_only_its_own_claim() {
        let state = DiscoveryState::default();
        let now = Instant::now();
        let (stale, _) = state.begin_scan("main", &[], now).unwrap();
        state.finish_scan(stale);
        assert!(!state.scan_is_running());

        let (current, token) = state.begin_scan("library-2", &[], now).unwrap();
        state.finish_scan(stale);
        assert!(
            state.scan_is_running(),
            "a late completion must not free a newer scan's claim"
        );
        assert!(!token.is_cancelled(), "finishing is not cancelling");

        state.finish_scan(current);
        assert!(!state.scan_is_running());
    }

    /// The same defect on the browse, and the one that is genuinely silent
    /// today: two Library windows browse, and the first to close must not take
    /// the mDNS stream away from the one still on screen. The survivor gets no
    /// event when that happens, its Nearby list just stops changing.
    #[test]
    fn one_library_window_closing_leaves_the_others_browse_running() {
        let state = DiscoveryState::default();
        let token = state
            .subscribe_browse("main", ALL_WINDOWS_EXIST)
            .expect("the first window starts the browse");
        assert!(
            state
                .subscribe_browse("library-2", ALL_WINDOWS_EXIST)
                .is_none(),
            "the second window joins the running browse rather than starting one"
        );

        assert!(
            !state.unsubscribe_browse("library-2", ALL_WINDOWS_EXIST),
            "not the last one out"
        );
        assert!(!token.is_cancelled(), "`main` is still watching");

        assert!(state.unsubscribe_browse("main", ALL_WINDOWS_EXIST));
        assert!(token.is_cancelled(), "the last one out turns it off");
    }

    /// A window that went away without unsubscribing (a crash, or a close whose
    /// cleanup never ran) must not hold the browse open for the rest of the
    /// process.
    #[test]
    fn a_vanished_window_stops_holding_the_browse_open() {
        let state = DiscoveryState::default();
        let token = state.subscribe_browse("main", ALL_WINDOWS_EXIST).unwrap();
        state.subscribe_browse("library-2", ALL_WINDOWS_EXIST);

        // `main` is gone and never said so; `library-2` closes normally.
        let only_library: &dyn Fn(&str) -> bool = &|label: &str| label == "library-2";
        assert!(state.unsubscribe_browse("library-2", only_library));
        assert!(token.is_cancelled());
    }

    /// App exit is still a full stop, and `lib.rs` calls exactly this on the
    /// exit path. Reference counting the browse must not have made it
    /// survivable.
    #[test]
    fn cancel_all_still_stops_the_browse_and_the_scan() {
        let state = DiscoveryState::default();
        let browse = state.subscribe_browse("main", ALL_WINDOWS_EXIST).unwrap();
        state.subscribe_browse("library-2", ALL_WINDOWS_EXIST);
        let (_, scan) = state.begin_scan("main", &[], Instant::now()).unwrap();

        state.cancel_all();

        assert!(
            browse.is_cancelled(),
            "no subscriber count outranks app exit"
        );
        assert!(scan.is_cancelled());
        assert!(!state.scan_is_running());
        // …and the subscriber set went with it, so the next window in is the
        // one that starts the browse rather than joining a token that is gone.
        assert!(state.subscribe_browse("main", ALL_WINDOWS_EXIST).is_some());
    }

    /// Stop cancels the running scan's token and keeps the slot until the scan
    /// reports back, so a second scan cannot start under the first one's
    /// completion.
    #[test]
    fn stop_scan_cancels_the_running_scan_and_holds_the_slot_until_it_ends() {
        let state = DiscoveryState::default();
        assert!(!state.stop_scan(), "nothing to stop yet");

        let (id, token) = state
            .begin_scan("main", &["10.0.0.0/16".to_string()], Instant::now())
            .unwrap();
        assert!(state.stop_scan());
        assert!(token.is_cancelled());
        assert!(
            state.scan_is_running(),
            "the slot is the scan task's to give back"
        );
        assert!(state.begin_scan("library-2", &[], Instant::now()).is_err());

        state.finish_scan(id);
        assert!(!state.scan_is_running());
        assert!(state.begin_scan("library-2", &[], Instant::now()).is_ok());
    }

    /// A window that goes away stops the scan it started and no other.
    #[test]
    fn closing_a_window_stops_only_the_scan_it_started() {
        let state = DiscoveryState::default();
        let (_, token) = state.begin_scan("main", &[], Instant::now()).unwrap();

        assert!(!state.stop_scan_started_by("library-2"));
        assert!(!token.is_cancelled());

        assert!(state.stop_scan_started_by("main"));
        assert!(token.is_cancelled());
    }
}

#[cfg(test)]
mod protocol_registry_tests {
    use super::*;

    /// A registry for tests. The pin store is empty, which is exactly right:
    /// these assert which drivers are built, not what any of them trusts.
    fn test_registry() -> ProtocolRegistry {
        ProtocolRegistry::new(Arc::new(Mutex::new(ssh_transport::HostKeyStore::new())))
    }

    #[test]
    fn the_vnc_driver_is_registered_and_answers_on_5900() {
        let registry = test_registry();
        let driver = registry
            .get(ProtocolKind::Vnc)
            .expect("this build speaks VNC");
        assert_eq!(driver.kind(), ProtocolKind::Vnc);
        assert_eq!(driver.default_port(), 5900);
    }

    #[test]
    fn the_ssh_driver_is_registered_and_answers_on_22() {
        let registry = test_registry();
        let driver = registry
            .get(ProtocolKind::Ssh)
            .expect("this build speaks SSH");
        assert_eq!(driver.kind(), ProtocolKind::Ssh);
        assert_eq!(driver.default_port(), 22);
    }

    #[test]
    fn the_rdp_driver_is_registered_and_answers_on_3389() {
        let registry = test_registry();
        let driver = registry
            .get(ProtocolKind::Rdp)
            .expect("this build speaks RDP");
        assert_eq!(driver.kind(), ProtocolKind::Rdp);
        assert_eq!(driver.default_port(), 3389);
    }

    /// The registry is what a third protocol changes, so pin its membership:
    /// a driver added without a decision here fails this test.
    #[test]
    fn four_protocols_are_registered_today() {
        let registry = test_registry();
        let built: Vec<_> = ProtocolKind::ALL
            .iter()
            .copied()
            .filter(|k| registry.get(*k).is_some())
            .collect();
        assert_eq!(
            built,
            vec![
                ProtocolKind::Vnc,
                ProtocolKind::Rdp,
                ProtocolKind::Ssh,
                ProtocolKind::Boundary
            ]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session registry plus the command receivers that keep its entries
    /// looking alive, `SessionEntry::is_live` reads the channel, so dropping
    /// the receiver is exactly how a test spells "this session has died".
    #[derive(Default)]
    struct Registry {
        sessions: HashMap<String, SessionEntry>,
        keepalive: Vec<tokio::sync::mpsc::Receiver<vnc_core::ClientCommand>>,
    }

    impl Registry {
        fn add(
            &mut self,
            id: &str,
            profile_id: Option<&str>,
            address: &str,
            port: u16,
        ) -> &mut Self {
            self.add_kind(ProtocolKind::Vnc, id, profile_id, address, port)
        }

        fn add_kind(
            &mut self,
            kind: ProtocolKind,
            id: &str,
            profile_id: Option<&str>,
            address: &str,
            port: u16,
        ) -> &mut Self {
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            self.keepalive.push(rx);
            self.sessions.insert(
                id.to_string(),
                SessionEntry {
                    handle: SessionHandle {
                        id: id.to_string(),
                        kind,
                        commands: tx,
                        cancel: tokio_util::sync::CancellationToken::new(),
                    },
                    window_label: format!("session-{id}"),
                    profile_id: profile_id.map(str::to_string),
                    address: address.to_string(),
                    port,
                    started_at: Instant::now(),
                    thumbnails: Default::default(),
                    last_pointer_mask: Arc::new(std::sync::atomic::AtomicI32::new(-1)),
                    facts: Default::default(),
                    delivered: Default::default(),
                },
            );
            self
        }

        /// Model a session that has died but whose registry entry has not been
        /// reaped yet.
        fn kill(&mut self, id: &str) -> &mut Self {
            self.keepalive.clear();
            self.sessions[id].handle.shutdown();
            self
        }
    }

    fn one(id: &str, profile_id: Option<&str>, address: &str, port: u16) -> Registry {
        let mut reg = Registry::default();
        reg.add(id, profile_id, address, port);
        reg
    }

    const ALL_WINDOWS_EXIST: &dyn Fn(&str) -> bool = &|_: &str| true;
    const NO_WINDOWS: &dyn Fn(&str) -> bool = &|_: &str| false;

    #[test]
    fn a_saved_profile_identifies_the_machine_even_if_its_address_changed() {
        let reg = one("s1", Some("host-a"), "10.0.0.5", 5900);
        // Same profile, new address (DHCP moved it), still the same machine.
        let key = MachineKey::new(ProtocolKind::Vnc, Some("host-a"), "10.0.0.99", 5901);
        assert_eq!(
            find_live_session(&reg.sessions, &key, ALL_WINDOWS_EXIST),
            Some(ExistingWindow {
                session_id: "s1".into(),
                window_label: "session-s1".into(),
            })
        );
    }

    #[test]
    fn different_profiles_at_one_endpoint_are_different_machines() {
        let reg = one("s1", Some("host-a"), "10.0.0.5", 5900);
        let key = MachineKey::new(ProtocolKind::Vnc, Some("host-b"), "10.0.0.5", 5900);
        assert_eq!(
            find_live_session(&reg.sessions, &key, ALL_WINDOWS_EXIST),
            None
        );
    }

    #[test]
    fn ad_hoc_sessions_fall_back_to_address_and_port() {
        let reg = one("s1", None, "Studio.local", 5900);
        // Case and the mDNS trailing dot must not split one machine in two.
        let same = MachineKey::new(ProtocolKind::Vnc, None, "studio.local.", 5900);
        assert!(find_live_session(&reg.sessions, &same, ALL_WINDOWS_EXIST).is_some());
    }

    /// Someone who has genuinely put RDP on 5900 must get a connection, not
    /// the VNC window they already had open at that address (PRDRDP/07 §4.12).
    #[test]
    fn two_protocols_at_one_endpoint_are_two_machines() {
        let mut reg = Registry::default();
        reg.add_kind(ProtocolKind::Vnc, "s1", None, "10.0.0.5", 5900);
        let rdp = MachineKey::new(ProtocolKind::Rdp, None, "10.0.0.5", 5900);
        assert_eq!(
            find_live_session(&reg.sessions, &rdp, ALL_WINDOWS_EXIST),
            None
        );

        let vnc = MachineKey::new(ProtocolKind::Vnc, None, "10.0.0.5", 5900);
        assert!(find_live_session(&reg.sessions, &vnc, ALL_WINDOWS_EXIST).is_some());
    }

    #[test]
    fn a_different_port_is_a_different_machine() {
        let reg = one("s1", None, "10.0.0.5", 5900);
        let other = MachineKey::new(ProtocolKind::Vnc, None, "10.0.0.5", 5901);
        assert_eq!(
            find_live_session(&reg.sessions, &other, ALL_WINDOWS_EXIST),
            None
        );
    }

    #[test]
    fn a_profile_session_is_not_matched_by_a_bare_endpoint_connect() {
        // Quick-connecting to the address a saved host happens to use is an
        // ad-hoc session; it gets its own window rather than hijacking the
        // profile's.
        let reg = one("s1", Some("host-a"), "10.0.0.5", 5900);
        let adhoc = MachineKey::new(ProtocolKind::Vnc, None, "10.0.0.5", 5900);
        assert_eq!(
            find_live_session(&reg.sessions, &adhoc, ALL_WINDOWS_EXIST),
            None
        );
    }

    #[test]
    fn a_dead_but_unreaped_session_does_not_block_reconnecting() {
        let mut reg = one("s1", Some("host-a"), "10.0.0.5", 5900);
        reg.kill("s1");
        let key = MachineKey::new(ProtocolKind::Vnc, Some("host-a"), "10.0.0.5", 5900);
        assert_eq!(
            find_live_session(&reg.sessions, &key, ALL_WINDOWS_EXIST),
            None
        );
    }

    #[test]
    fn a_session_whose_window_is_gone_does_not_block_reconnecting() {
        let reg = one("s1", Some("host-a"), "10.0.0.5", 5900);
        let key = MachineKey::new(ProtocolKind::Vnc, Some("host-a"), "10.0.0.5", 5900);
        assert_eq!(find_live_session(&reg.sessions, &key, NO_WINDOWS), None);
    }

    #[test]
    fn sessions_to_other_machines_are_never_focused() {
        let mut reg = Registry::default();
        reg.add("s1", Some("host-a"), "10.0.0.5", 5900)
            .add("s2", None, "10.0.0.7", 5900);
        let third = MachineKey::new(ProtocolKind::Vnc, Some("host-c"), "10.0.0.9", 5900);
        assert_eq!(
            find_live_session(&reg.sessions, &third, ALL_WINDOWS_EXIST),
            None
        );
    }

    #[test]
    fn the_most_recent_matching_session_is_the_one_focused() {
        let mut reg = Registry::default();
        reg.add("s1", Some("host-a"), "10.0.0.5", 5900)
            .add("s2", Some("host-a"), "10.0.0.5", 5900);
        let earlier = reg.sessions["s1"].started_at - std::time::Duration::from_secs(5);
        reg.sessions.get_mut("s1").unwrap().started_at = earlier;
        let key = MachineKey::new(ProtocolKind::Vnc, Some("host-a"), "10.0.0.5", 5900);
        assert_eq!(
            find_live_session(&reg.sessions, &key, ALL_WINDOWS_EXIST)
                .map(|w| w.session_id)
                .as_deref(),
            Some("s2")
        );
    }

    /// An RDP save fills the three `rdp_*` fields and leaves everything else
    /// alone. The SSH passphrase is the one that used to be lost.
    #[test]
    fn an_rdp_save_leaves_the_other_secrets_alone() {
        let mut existing = vnc_store::StoredCredentials::default();
        existing.set_vnc_credential(None, "vnc-pass");
        existing.ssh_passphrase = Some("ssh-pass".into());

        let merged = PendingCredentialSave {
            protocol: ProtocolKind::Rdp,
            username: Some("alice".into()),
            domain: Some("CORP".into()),
            password: "rdp-pass".into(),
        }
        .merge_into(Some(existing));

        assert_eq!(merged.rdp_user.as_deref(), Some("alice"));
        assert_eq!(merged.rdp_domain.as_deref(), Some("CORP"));
        assert_eq!(merged.rdp_password.as_deref(), Some("rdp-pass"));
        assert_eq!(merged.vnc_password.as_deref(), Some("vnc-pass"));
        assert_eq!(merged.ssh_passphrase.as_deref(), Some("ssh-pass"));
    }

    /// The VNC rule is unchanged: a username means an identity-carrying
    /// method, so it lands in the `vencrypt_*` pair, and no RDP field moves.
    #[test]
    fn a_vnc_save_still_splits_on_the_username() {
        let named = PendingCredentialSave {
            protocol: ProtocolKind::Vnc,
            username: Some("bob".into()),
            domain: None,
            password: "pw".into(),
        }
        .merge_into(None);
        assert_eq!(named.vencrypt_user.as_deref(), Some("bob"));
        assert_eq!(named.vencrypt_pass.as_deref(), Some("pw"));
        assert!(named.rdp_password.is_none());

        let anonymous = PendingCredentialSave {
            protocol: ProtocolKind::Vnc,
            username: None,
            domain: None,
            password: "pw".into(),
        }
        .merge_into(None);
        assert_eq!(anonymous.vnc_password.as_deref(), Some("pw"));
        assert!(anonymous.vencrypt_user.is_none());
    }

    /// The password never reaches a log line. The domain deliberately does:
    /// it is the commonest reason an NLA logon is refused.
    #[test]
    fn the_pending_save_prints_its_domain_and_hides_its_password() {
        let text = format!(
            "{:?}",
            PendingCredentialSave {
                protocol: ProtocolKind::Rdp,
                username: Some("alice".into()),
                domain: Some("CORP".into()),
                password: "hunter2".into(),
            }
        );
        assert!(text.contains("CORP"), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
    }

    fn pending(id: &str, key: MachineKey, age: std::time::Duration) -> (String, PendingWindow) {
        (
            id.to_string(),
            PendingWindow {
                key,
                window_label: format!("session-{id}"),
                opened_at: Instant::now() - age,
            },
        )
    }

    #[test]
    fn a_window_that_is_still_booting_counts_as_already_open() {
        let key = MachineKey::new(ProtocolKind::Vnc, Some("host-a"), "10.0.0.5", 5900);
        let opening: HashMap<_, _> = vec![pending(
            "s1",
            key.clone(),
            std::time::Duration::from_millis(50),
        )]
        .into_iter()
        .collect();
        assert_eq!(
            find_opening_window(&opening, &key, Instant::now(), ALL_WINDOWS_EXIST)
                .map(|w| w.session_id)
                .as_deref(),
            Some("s1")
        );
    }

    #[test]
    fn a_window_that_never_connected_stops_blocking_after_the_grace_period() {
        let key = MachineKey::new(ProtocolKind::Vnc, Some("host-a"), "10.0.0.5", 5900);
        let opening: HashMap<_, _> = vec![pending("s1", key.clone(), OPENING_GRACE * 2)]
            .into_iter()
            .collect();
        assert_eq!(
            find_opening_window(&opening, &key, Instant::now(), ALL_WINDOWS_EXIST),
            None
        );
        // …and a closed window never blocks, however recent.
        let fresh: HashMap<_, _> = vec![pending(
            "s2",
            key.clone(),
            std::time::Duration::from_millis(1),
        )]
        .into_iter()
        .collect();
        assert_eq!(
            find_opening_window(&fresh, &key, Instant::now(), NO_WINDOWS),
            None
        );
    }
}
