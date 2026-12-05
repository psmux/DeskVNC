//! A limb with nothing behind it but a recorder.
//!
//! ## Why this ships rather than living in `tests/`
//!
//! `agent-plane` has no live sessions to drive: the shell wiring that would
//! hand it a `SessionHandle` off `ProtocolRegistry` does not exist yet. Without
//! something here, the only way to exercise the MCP round trip would be by hand
//! against a running application, which is exactly the kind of verification
//! that stops happening.
//!
//! So `dvv mcp --stdio --fake` and `dvv --fake <verb>` run the whole surface
//! against this, and the integration tests drive the same code path a user
//! would. `SessionHandle` is a plain struct over an `mpsc::Sender`
//! (`crates/remote-core/src/driver.rs`), so a fake session is a channel and a
//! `Vec`, and the test reads exactly what the plane put on the wire, in order.
//! That is the whole reason the lowering in `agent-plane` is pure and the
//! dispatcher is the only thing that sends.
//!
//! It is deliberately more generous than any real limb, for the reason
//! `agent-plane`'s own test limb gives: a test for one refusal should not trip
//! over an unrelated one. A real limb narrows the capability list and
//! `CapabilitySet::intersect` does the rest.

use crate::error::{codes, ToolError};
use crate::plane::{
    FileEntry, FileOp, FileOutcome, HostRecord, InputRefused, LeaseAsk, LiveSession, Nudge,
    OpenRequest, RemoteClip, SessionClosed, SessionSource, TypingRefused,
};
use agent_plane::{Attach, Damage, Frame, FrameSource, LimbRegistry, PerceptionUnavailable};
use limb_core::capability::Capability;
use limb_core::fence::GeometryGeneration;
use limb_core::identity::{LimbId, MachineKey, Slot};
use limb_core::limb::{
    Confidence, Degraded, Grounding, Limb, LimbDescription, LimbLimits, PerceptionSet, Preference,
    QuiescencePolicy, QuiescenceSignal, Support,
};
use limb_core::observation::Timestamp;
use limb_core::{ClientCommand, IntentName, ProtocolKind, Rect, SessionStats};
use remote_core::driver::{OptionsMismatch, ProtocolDriver, SessionHandle};
use remote_core::events::SessionEvent;
use remote_core::options::ConnectOptions;
use remote_core::state::SessionState;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::mpsc;

/// How many commands a fake session's channel holds.
///
/// Two hundred and fifty six, matching VNC's own intent channel, because the
/// plane reserves half of whatever it is handed for the webview's input path
/// and a smaller number here would make the plane shed in a test for reasons
/// the test is not about.
const CHANNEL: usize = 256;

/// Where `~` goes on a fake machine.
///
/// Named rather than spelled inline, because the tests assert on the absolute
/// path a listing comes back with and a second spelling of it would be a test
/// that passes against itself.
pub const FAKE_HOME: &str = "/home/agent";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Everything the plane put on this limb's wire, in order.
///
/// Drained on demand rather than by a background task, so there is no timing in
/// it: a test that calls [`Recorder::commands`] after an awaited dispatch sees
/// everything that dispatch sent and nothing that has not been sent yet.
pub struct Recorder {
    receiver: Mutex<mpsc::Receiver<ClientCommand>>,
    seen: Mutex<Vec<ClientCommand>>,
    /// Key presses ever received, which [`Recorder::clear`] does not reset,
    /// so a far side refusal can be counted across a cleared recorder.
    presses: Mutex<u64>,
}

impl Recorder {
    fn new(receiver: mpsc::Receiver<ClientCommand>) -> Recorder {
        Recorder {
            receiver: Mutex::new(receiver),
            seen: Mutex::new(Vec::new()),
            presses: Mutex::new(0),
        }
    }

    fn pump(&self) {
        let mut receiver = lock(&self.receiver);
        let mut seen = lock(&self.seen);
        while let Ok(command) = receiver.try_recv() {
            if matches!(command, ClientCommand::Key { down: true, .. }) {
                *lock(&self.presses) += 1;
            }
            seen.push(command);
        }
    }

    /// Every command so far, in order.
    pub fn commands(&self) -> Vec<ClientCommand> {
        self.pump();
        lock(&self.seen).clone()
    }

    /// The same, as the names a watch line would print.
    ///
    /// The assertion most tests want reads better this way: `["pointer(...)",
    /// "release all keys"]` says the rule out loud where a match over an enum
    /// does not.
    pub fn names(&self) -> Vec<String> {
        self.commands()
            .iter()
            .map(crate::watch::command_name)
            .collect()
    }

    /// Forget everything so far, so a later assertion is about one action.
    pub fn clear(&self) {
        self.pump();
        lock(&self.seen).clear();
    }
}

/// A framebuffer that reports whatever a test told it to.
///
/// A mirror with no decoder behind it. It answers a read with a small encoded
/// blob and answers damage from a queue, so `dvv_wait` has something to settle
/// on and `dvv_screen` has something to return, and neither needs a server.
pub struct FakeFrames {
    size: (u16, u16),
    pending: Mutex<Vec<Rect>>,
    /// Until when a read refuses as priming, the way a mirror waiting for a
    /// full refresh over a slow link does.
    priming_until: Mutex<Option<std::time::Instant>>,
}

impl FakeFrames {
    /// A mirror over a framebuffer of this size, with nothing changing.
    pub fn new(size: (u16, u16)) -> FakeFrames {
        FakeFrames {
            size,
            pending: Mutex::new(Vec::new()),
            priming_until: Mutex::new(None),
        }
    }

    /// Refuse reads as priming for this long, as a mirror does while a full
    /// refresh of a large screen is still on its way.
    pub fn priming_for(&self, how_long: std::time::Duration) {
        *lock(&self.priming_until) = Some(std::time::Instant::now() + how_long);
    }

    /// Tell the mirror something changed. The next [`FrameSource::damage`] call
    /// reports it and the one after that reports nothing, which is how a real
    /// damage log behaves: a read advances a per reader cursor.
    pub fn damaged(&self, rect: Rect) {
        lock(&self.pending).push(rect);
    }
}

impl FrameSource for FakeFrames {
    fn frame(
        &self,
        region: Option<Rect>,
        _scale: Option<f32>,
        _at: Timestamp,
    ) -> Result<Frame, PerceptionUnavailable> {
        if lock(&self.priming_until).is_some_and(|until| std::time::Instant::now() < until) {
            return Err(PerceptionUnavailable(
                "the mirror is priming: a full refresh is on its way".to_string(),
            ));
        }
        let covers = region.unwrap_or(Rect::new(0, 0, self.size.0, self.size.1));
        // A description rather than pixels. Nothing in this build decodes a
        // framebuffer, and returning bytes that look like an image would be a
        // fake that lies in the one direction that matters: an agent cannot
        // tell a picture of a blank screen from a picture that was never taken.
        let described = format!(
            "{{\"fake\":true,\"covers\":{{\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}}}",
            covers.x, covers.y, covers.width, covers.height
        );
        Ok(Frame {
            bytes: crate::into_bytes(described.into_bytes()),
            covers,
            generation: GeometryGeneration::FIRST,
            complete: true,
        })
    }

    fn damage(&self) -> Option<Damage> {
        let rects: Vec<Rect> = lock(&self.pending).drain(..).collect();
        if rects.is_empty() {
            return None;
        }
        let bounds = rects
            .iter()
            .fold(Rect::new(0, 0, 0, 0), |acc, r| acc.union(r));
        Some(Damage {
            bounds,
            coverage: 1.0,
            rects,
            generation: GeometryGeneration::FIRST,
        })
    }
}

/// A limb that answers a card and takes commands.
pub struct FakeLimb {
    kind: ProtocolKind,
    grounding: Grounding,
    max_slots: Option<u16>,
    /// Set while the person at the far side lets the helper only watch, as
    /// a Boundary computer can. See [`FakeSource::watch_only`].
    watching: Arc<std::sync::atomic::AtomicBool>,
}

impl FakeLimb {
    /// A desktop, addressed in framebuffer pixels.
    pub fn desktop() -> FakeLimb {
        FakeLimb {
            kind: ProtocolKind::Vnc,
            grounding: Grounding::Pixels,
            max_slots: Some(4),
            watching: Arc::default(),
        }
    }

    /// A terminal, addressed in character cells.
    pub fn terminal() -> FakeLimb {
        FakeLimb {
            kind: ProtocolKind::Ssh,
            grounding: Grounding::Cells,
            max_slots: None,
            watching: Arc::default(),
        }
    }
}

impl ProtocolDriver for FakeLimb {
    fn kind(&self) -> ProtocolKind {
        self.kind
    }

    fn spawn(
        &self,
        id: String,
        _options: ConnectOptions,
        _events: mpsc::Sender<SessionEvent>,
    ) -> Result<SessionHandle, OptionsMismatch> {
        // A handle with a receiver nobody holds, which fills and then reports
        // the channel full. Implemented rather than left as `unimplemented!()`
        // because `Limb` is a supertrait of `ProtocolDriver` and a panic in a
        // required method is a landmine for the first caller who reaches it.
        let (commands, _receiver) = mpsc::channel(CHANNEL);
        Ok(SessionHandle {
            id,
            kind: self.kind,
            commands,
            // `CancellationToken::default()` is `new()`. Built through
            // `Default` because this crate's manifest does not carry
            // `tokio-util` and does not need to: nothing here cancels anything.
            cancel: Default::default(),
        })
    }
}

impl Limb for FakeLimb {
    fn describe(&self) -> LimbDescription {
        match self.grounding {
            Grounding::Cells => LimbDescription {
                what: "A login shell on a PTY, with no machine behind it.",
                coordinates: "Character cells, columns and rows.",
                settling: "Settled means no output for the quiet window, which is exact about the wire and silent about whether the far side is thinking.",
                preference: Preference::Preferred,
                preference_reason: "Text is the one modality where an agent is not guessing.",
                steer_away: None,
            },
            _ => LimbDescription {
                what: "A remote desktop over RFB, with no machine behind it.",
                coordinates: "Framebuffer pixels, one space for the whole desktop, origin top left.",
                settling: "Settled means no damage for the quiet window, which is inferred from rectangles the server chose to send.",
                preference: Preference::Fallback,
                preference_reason: "Pixels cost more than text and say less.",
                steer_away: Some(
                    "If this machine also answers over SSH, read there and act here.",
                ),
            },
        }
    }

    fn capabilities(&self) -> &'static [Capability] {
        &[
            Capability::View,
            Capability::Capture,
            Capability::Control,
            Capability::Open,
            Capability::Close,
            Capability::HostsRead,
            Capability::ClipboardRead,
            Capability::ClipboardWrite,
            Capability::TerminalRead,
            Capability::TerminalWrite,
            Capability::Exec,
        ]
    }

    fn supports(&self, intent: IntentName) -> Support {
        use IntentName::*;
        let watching = self.watching.load(std::sync::atomic::Ordering::Relaxed);
        match intent {
            Type | Press | Move | Click | Drag | Scroll if watching => Support::Unsupported {
                because: "the person at that computer lets this helper watch only",
            },
            Type | Press | Tune | ClipboardGet | ClipboardSet | SendBytes => Support::Lowered,
            Move | Click | Drag | Scroll => match self.grounding {
                Grounding::Pixels => Support::Lowered,
                _ => Support::Unsupported {
                    because: "a PTY has no pointer; type instead, or act on the desktop connection for the same machine",
                },
            },
            Wait | ReadScreen | Capture | Cancel => Support::Observed,
            Scancode => Support::Unsupported {
                because: "this connection refuses raw scancodes outright, whatever the grant carries: a scancode types what the remote layout says that key is, and nothing anywhere reports the difference",
            },
            Exec | PtyRun | Declare => Support::Native,
            // `IntentName` is `#[non_exhaustive]`. An intent added after this
            // build is refused with a sentence rather than accepted and
            // dropped, because an intent that ends silently makes an agent wait
            // rather than retry.
            _ => Support::Unsupported {
                because: "this connection was written before that intent existed",
            },
        }
    }

    fn perception(&self) -> PerceptionSet {
        PerceptionSet {
            frames: matches!(self.grounding, Grounding::Pixels),
            cells: matches!(self.grounding, Grounding::Cells),
            structure: false,
        }
    }

    fn grounding(&self) -> Grounding {
        self.grounding
    }

    fn quiescence(&self) -> QuiescencePolicy {
        QuiescencePolicy {
            signal: match self.grounding {
                Grounding::Cells => QuiescenceSignal::OutputBytes,
                _ => QuiescenceSignal::Damage,
            },
            default_quiet: Duration::from_millis(750),
            // Nothing in this tree can report exact quiescence on a
            // framebuffer, and a fake that claimed to would train a reader to
            // trust a number that is inferred everywhere else.
            confidence: Confidence::Inferred,
        }
    }

    fn limits(&self) -> LimbLimits {
        LimbLimits {
            max_in_flight: 1,
            pointer_per_sec: 60,
            keys_per_sec: 60,
            bytes_per_sec: 1_000_000,
            max_slots: self.max_slots,
        }
    }

    fn degraded(&self, _stats: &SessionStats) -> Option<Degraded> {
        None
    }
}

/// One machine this source can open, as a person would have saved it.
#[derive(Debug, Clone)]
pub struct FakeHost {
    pub host_id: String,
    pub address: String,
    pub port: u16,
    pub protocol: ProtocolKind,
    pub size: (u16, u16),
    /// Whether this limb gets a framebuffer mirror. A terminal never does.
    pub mirror: bool,
}

impl FakeHost {
    /// A desktop at this address.
    pub fn desktop(host_id: &str, address: &str) -> FakeHost {
        FakeHost {
            host_id: host_id.to_string(),
            address: address.to_string(),
            port: 5900,
            protocol: ProtocolKind::Vnc,
            size: (1280, 720),
            mirror: true,
        }
    }

    /// A shell at this address.
    pub fn terminal(host_id: &str, address: &str) -> FakeHost {
        FakeHost {
            host_id: host_id.to_string(),
            address: address.to_string(),
            port: 22,
            protocol: ProtocolKind::Ssh,
            size: (120, 40),
            mirror: false,
        }
    }
}

/// A source that opens fake limbs.
pub struct FakeSource {
    hosts: Vec<FakeHost>,
    recorders: Mutex<BTreeMap<String, Arc<Recorder>>>,
    /// The sending half of each limb's channel, so reopening the same machine
    /// at the same slot reuses the session rather than replacing it.
    channels: Mutex<BTreeMap<String, mpsc::Sender<ClientCommand>>>,
    mirrors: Mutex<BTreeMap<String, Arc<FakeFrames>>>,
    states: Mutex<BTreeMap<String, SessionState>>,
    /// Sessions "the application" has open, by limb id, whether or not this
    /// plane attached them: what `live` lists and `close` ends. Empty until a
    /// test opens one with [`FakeSource::open_in_app`] or the plane opens one.
    live: Mutex<BTreeMap<String, FakeHost>>,
    /// Every session `close` ended, in order.
    closed: Mutex<Vec<String>>,
    /// What each machine last copied, as the application would hold it.
    clipboards: Mutex<BTreeMap<String, RemoteClip>>,
    /// The SFTP sidecar every fake machine shares: a map from an absolute
    /// path to the bytes at it.
    ///
    /// A map and NOT a filesystem. There are no permissions here, no
    /// ownership, no symlinks and no disk that can be full, because what the
    /// tests over this are about is the plane's own gates and a file surviving
    /// them byte for byte. A fake that reimplemented SFTP would be a second
    /// implementation to disagree with the first.
    ///
    /// Shared by every limb, which is the one place this is more generous than
    /// the real thing, and it is the same generosity the rest of this file
    /// already takes: a test about one refusal should not trip over an
    /// unrelated one.
    disk: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Which limbs the shell would currently refuse text on, and the sentence
    /// it would refuse with.
    ///
    /// Empty by default, which is the honest answer for a fake: the content
    /// fence's two numbers live in the shell, beside the damage stream, and
    /// there is no damage stream here. A test that wants to prove the adapter
    /// stops a `Type` before lowering it says so with
    /// [`FakeSource::refuse_typing`].
    typing_refusals: Mutex<BTreeMap<String, TypingRefused>>,
    /// Which limbs' far side accepts only so many more key presses, and the
    /// refusal it answers the rest with. See [`FakeSource::refuse_presses_after`].
    press_refusals: Mutex<BTreeMap<String, PressRefusal>>,
    /// The lease the application would keep for each session, shared with
    /// every other fake process handed the same board, and this process's
    /// attachment id on it. `None` is an application that keeps none, which
    /// is what every fake was before the lease moved into the viewer.
    shared: Option<(Arc<Mutex<agent_lease::Board>>, String)>,
    /// Refuse a mirror for any desktop larger than this many pixels, the way
    /// the application's mirror budget does. `None` admits every size.
    mirror_budget: Mutex<Option<u64>>,
    /// Every repaint or reconnect asked of a limb, by limb id, in order.
    nudges: Mutex<Vec<(String, Nudge)>>,
    /// Each attached limb's watch only switch, by limb id.
    watching: Mutex<BTreeMap<String, Arc<std::sync::atomic::AtomicBool>>>,
    /// Sessions somebody opened by address and never saved, by limb id, with
    /// the session id the application lists them under. See
    /// [`FakeSource::open_unsaved_in_app`].
    unsaved: Mutex<BTreeMap<String, String>>,
}

/// A far side that takes `allowed` more key presses and refuses the rest.
struct PressRefusal {
    allowed: u64,
    /// The recorder's press count when this was set, or at the last settle.
    settled: u64,
    refusal: TypingRefused,
}

impl FakeSource {
    /// A source over these machines.
    pub fn new(hosts: Vec<FakeHost>) -> FakeSource {
        FakeSource {
            hosts,
            recorders: Mutex::new(BTreeMap::new()),
            channels: Mutex::new(BTreeMap::new()),
            mirrors: Mutex::new(BTreeMap::new()),
            states: Mutex::new(BTreeMap::new()),
            live: Mutex::new(BTreeMap::new()),
            closed: Mutex::new(Vec::new()),
            clipboards: Mutex::new(BTreeMap::new()),
            disk: Mutex::new(BTreeMap::new()),
            typing_refusals: Mutex::new(BTreeMap::new()),
            press_refusals: Mutex::new(BTreeMap::new()),
            shared: None,
            nudges: Mutex::new(Vec::new()),
            mirror_budget: Mutex::new(None),
            watching: Mutex::new(BTreeMap::new()),
            unsaved: Mutex::new(BTreeMap::new()),
        }
    }

    /// This source as one agent process among several, all arbitrated by
    /// one board the way DeskVNCViewer arbitrates every connection. Two
    /// sources handed the same board and different attachment ids are two
    /// agents contending for the same machines.
    #[must_use]
    pub fn sharing(mut self, board: Arc<Mutex<agent_lease::Board>>, attachment_id: &str) -> Self {
        self.shared = Some((board, attachment_id.to_string()));
        self
    }

    /// One desktop and one terminal, which is the smallest set that exercises
    /// both groundings and the steer away sentence between them.
    pub fn two_machines() -> FakeSource {
        FakeSource::new(vec![
            FakeHost::desktop("h_lab01", "10.0.0.5"),
            FakeHost::terminal("h_lab02", "10.0.0.6"),
        ])
    }

    /// Refuse a mirror for a desktop over `pixels`, with the code and the
    /// kind of sentence the application's budget refuses with.
    pub fn refuse_mirrors_over(&self, pixels: u64) {
        *lock(&self.mirror_budget) = Some(pixels);
    }

    /// Every repaint or reconnect asked so far, by limb id.
    pub fn nudges(&self) -> Vec<(String, Nudge)> {
        lock(&self.nudges).clone()
    }

    /// A saved machine opened in "the application" by somebody else, so it is
    /// live and not attached by this plane. Returns the limb id `dvv_limbs`
    /// would list it under.
    pub fn open_in_app(&self, host_id: &str) -> String {
        let host = self
            .hosts
            .iter()
            .find(|h| h.host_id == host_id)
            .expect("a machine this source publishes")
            .clone();
        let id = LimbRegistry::resolve(host.protocol, &MachineKey::profile(host_id), Slot(0));
        lock(&self.states).insert(id.to_string(), SessionState::Connected);
        lock(&self.live).insert(id.to_string(), host);
        id.to_string()
    }

    /// A machine somebody opened by address and never saved, as a person
    /// joins a Boundary support session by its invitation. The application
    /// lists it among the hosts as discovered, under its own session id and
    /// labelled with the address, and among the limbs with no saved machine
    /// behind it. Returns the limb id `dvv_limbs` would list it under.
    pub fn open_unsaved_in_app(
        &self,
        address: &str,
        protocol: ProtocolKind,
        session_id: &str,
    ) -> String {
        let port = protocol.default_port();
        let machine = MachineKey::endpoint(protocol, address, port);
        let id = LimbRegistry::resolve(protocol, &machine, Slot(0));
        let host = FakeHost {
            host_id: address.to_string(),
            address: address.to_string(),
            port,
            protocol,
            size: (1280, 720),
            mirror: true,
        };
        lock(&self.states).insert(id.to_string(), SessionState::Connected);
        lock(&self.live).insert(id.to_string(), host);
        lock(&self.unsaved).insert(id.to_string(), session_id.to_string());
        id.to_string()
    }

    /// The machine behind this limb copied `text`, and the application got it.
    pub fn copy_on_far_side(&self, limb: &str, text: &str) {
        let mut clipboards = lock(&self.clipboards);
        let seq = clipboards.get(limb).map_or(1, |clip| clip.seq + 1);
        clipboards.insert(
            limb.to_string(),
            RemoteClip {
                text: text.to_string(),
                seq,
                age_ms: Some(0),
            },
        );
    }

    /// The person ended this session in the application, as End session in
    /// DeskVNC Support does: the application no longer has it open, and the
    /// relay that carried the limb's commands stops.
    pub fn end_in_app(&self, limb: &str) {
        lock(&self.live).remove(limb);
        lock(&self.channels).remove(limb);
        if let Some(recorder) = lock(&self.recorders).get(limb) {
            lock(&recorder.receiver).close();
        }
    }

    /// Every session `close` ended, in order.
    pub fn closed_sessions(&self) -> Vec<String> {
        lock(&self.closed).clone()
    }

    /// What the plane put on this limb's wire.
    pub fn recorder(&self, limb: &str) -> Option<Arc<Recorder>> {
        lock(&self.recorders).get(limb).cloned()
    }

    /// Make this limb answer the way a shell whose screen has changed under
    /// the agent answers.
    pub fn refuse_typing(&self, limb: &str, why: &str) {
        lock(&self.typing_refusals).insert(
            limb.to_string(),
            TypingRefused {
                code: codes::SCREEN_CHANGED.to_string(),
                why: why.to_string(),
            },
        );
    }

    /// Make the far side of this limb accept `allowed` more key presses and
    /// refuse every one after them with `code`, the way the application
    /// refuses a `limb.command` partway through a long `type` when the screen
    /// changes or the session's queue stays full.
    pub fn refuse_presses_after(&self, limb: &str, allowed: u64, code: &str, why: &str) {
        let settled = self
            .recorder(limb)
            .map(|recorder| {
                recorder.pump();
                *lock(&recorder.presses)
            })
            .unwrap_or(0);
        lock(&self.press_refusals).insert(
            limb.to_string(),
            PressRefusal {
                allowed,
                settled,
                refusal: TypingRefused {
                    code: code.to_string(),
                    why: why.to_string(),
                },
            },
        );
    }

    /// Make the person at this limb's far side let the helper only watch, or
    /// give control back, the way a Boundary computer's person can at any
    /// time. The limb then refuses every pointer and keyboard intent.
    pub fn watch_only(&self, limb: &str, watching: bool) {
        if let Some(switch) = lock(&self.watching).get(limb) {
            switch.store(watching, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// This limb's mirror, so a test can say that something changed.
    pub fn mirror(&self, limb: &str) -> Option<Arc<FakeFrames>> {
        lock(&self.mirrors).get(limb).cloned()
    }

    /// Move a limb to another lifecycle state, the way the shell's event pump
    /// will.
    pub fn set_state(&self, limb: &str, state: SessionState) {
        lock(&self.states).insert(limb.to_string(), state);
    }

    /// Put a file on the fake machines, so a test can download one that was
    /// already there rather than only one it uploaded a moment ago.
    pub fn seed_file(&self, path: &str, bytes: &[u8]) {
        lock(&self.disk).insert(FakeSource::resolve(path), bytes.to_vec());
    }

    /// What is at that path now, so a test can assert on what an upload
    /// actually left behind rather than on what the answer said it did.
    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        lock(&self.disk).get(&FakeSource::resolve(path)).cloned()
    }

    /// `~` and a relative path both land under [`FAKE_HOME`], which is what
    /// the real sidecar's own `resolve` does with them.
    fn resolve(path: &str) -> String {
        let path = path.trim();
        if path == "~" {
            return FAKE_HOME.to_string();
        }
        if let Some(rest) = path.strip_prefix("~/") {
            return format!("{FAKE_HOME}/{rest}");
        }
        if path.starts_with('/') {
            return path.trim_end_matches('/').to_string();
        }
        format!("{FAKE_HOME}/{path}")
    }

    /// What a machine at a slot would be called, without opening it.
    pub fn limb_id(&self, host_id: &str, slot: Slot) -> Option<LimbId> {
        let host = self.hosts.iter().find(|h| h.host_id == host_id)?;
        Some(LimbRegistry::resolve(
            host.protocol,
            &MachineKey::profile(&host.host_id),
            slot,
        ))
    }
}

impl SessionSource for FakeSource {
    fn hosts(&self) -> Result<Vec<HostRecord>, ToolError> {
        let mut hosts: Vec<HostRecord> = self
            .hosts
            .iter()
            .map(|host| HostRecord {
                host_id: host.host_id.clone(),
                label: host.host_id.clone(),
                address: host.address.clone(),
                port: host.port,
                protocol: host.protocol.to_string(),
                // False, always. There is no keychain behind this source and a
                // fake that claimed a credential was stored would make the one
                // field an agent uses to predict a pause say the wrong thing.
                credential_stored: false,
                discovered: false,
            })
            .collect();
        // What is open and not saved, as the application lists it: under the
        // session's id, labelled with its address.
        let live = lock(&self.live);
        for (limb, session) in lock(&self.unsaved).iter() {
            if let Some(host) = live.get(limb) {
                hosts.push(HostRecord {
                    host_id: session.clone(),
                    label: host.address.clone(),
                    address: host.address.clone(),
                    port: host.port,
                    protocol: host.protocol.to_string(),
                    credential_stored: false,
                    discovered: true,
                });
            }
        }
        Ok(hosts)
    }

    fn open(&self, request: &OpenRequest) -> Result<Attach, ToolError> {
        let (host, machine) = match (&request.host_id, &request.address) {
            (Some(id), _) => {
                let host = self
                    .hosts
                    .iter()
                    .find(|h| &h.host_id == id)
                    .ok_or_else(|| {
                        ToolError::bad_request(format!(
                            "no saved machine is called {id}; call dvv_hosts for the ids"
                        ))
                    })?
                    .clone();
                let machine = MachineKey::profile(&host.host_id);
                (host, machine)
            }
            (None, Some(address)) => {
                let protocol = request.protocol.ok_or_else(|| {
                    ToolError::bad_request(
                        "protocol is required with address: a value this build does not know is a hard error and never a fallback, because falling back to VNC would dial the wrong protocol at an endpoint somebody configured for something else",
                    )
                })?;
                let port = request.port.unwrap_or_else(|| protocol.default_port());
                // Already normalised by the caller. An un-normalised name does
                // not fail here: it produces a DIFFERENT limb id for the same
                // machine, which is the failure `MachineKey::endpoint`'s own
                // doc comment exists to prevent somebody discovering.
                let address = address.trim().trim_end_matches('.').to_ascii_lowercase();
                let host = FakeHost {
                    host_id: address.clone(),
                    address: address.clone(),
                    port,
                    protocol,
                    size: match protocol {
                        ProtocolKind::Ssh => (120, 40),
                        _ => (1280, 720),
                    },
                    mirror: !matches!(protocol, ProtocolKind::Ssh),
                };
                let machine = MachineKey::endpoint(protocol, address, port);
                (host, machine)
            }
            (None, None) => {
                return Err(ToolError::bad_request(
                    "dvv_open needs a hostId from dvv_hosts, or an address with a protocol",
                ))
            }
        };

        let id = LimbRegistry::resolve(host.protocol, &machine, request.slot);

        // Reopening the same machine at the same slot is the SAME session, and
        // this is where that has to be true rather than merely stated. The
        // plane asks its source for an `Attach` before it consults the
        // registry, and the registry then hands back the limb it already has,
        // discarding what the source built. A source that minted a fresh
        // channel each time would leave the live limb writing into the
        // previous one and a caller reading a recorder that never sees
        // anything, which looks exactly like a plane that stopped sending.
        let commands = {
            let mut channels = lock(&self.channels);
            match channels.get(id.as_str()) {
                Some(sender) => sender.clone(),
                None => {
                    let (sender, receiver) = mpsc::channel(CHANNEL);
                    channels.insert(id.to_string(), sender.clone());
                    lock(&self.recorders).insert(id.to_string(), Arc::new(Recorder::new(receiver)));
                    sender
                }
            }
        };

        if host.mirror && request.perceive {
            let pixels = host.size.0 as u64 * host.size.1 as u64;
            if let Some(budget) = *lock(&self.mirror_budget) {
                if pixels > budget {
                    return Err(ToolError::new(
                        "BUDGET_REFUSED",
                        format!(
                            "a {}x{} mirror is {pixels} pixels and the per session budget is {budget}: nothing was allocated",
                            host.size.0, host.size.1
                        ),
                    ));
                }
            }
        }

        let frames: Option<Arc<dyn FrameSource>> = if host.mirror && request.perceive {
            let mut mirrors = lock(&self.mirrors);
            let mirror = mirrors
                .entry(id.to_string())
                .or_insert_with(|| Arc::new(FakeFrames::new(host.size)))
                .clone();
            Some(mirror)
        } else {
            None
        };

        // A freshly opened fake reaches `Connected` at once. A real one does
        // not, which is why `dvv_open` returns as soon as the session task is
        // spawned and an agent polls `dvv_status` or calls `dvv_wait` with
        // until connected.
        lock(&self.states).insert(id.to_string(), SessionState::Connected);
        lock(&self.live).insert(id.to_string(), host.clone());

        let mut limb = match host.protocol {
            ProtocolKind::Ssh => FakeLimb::terminal(),
            // Of the machine's own protocol, which the limb id is derived
            // from, as the application's limbs are.
            _ => FakeLimb {
                kind: host.protocol,
                ..FakeLimb::desktop()
            },
        };
        limb.watching = lock(&self.watching)
            .entry(id.to_string())
            .or_default()
            .clone();
        let driver: Arc<dyn Limb> = Arc::new(limb);
        Ok(Attach {
            driver,
            machine,
            slot: request.slot,
            host: host.address.clone(),
            handle: SessionHandle {
                id: id.to_string(),
                kind: host.protocol,
                commands,
                cancel: Default::default(),
            },
            size: host.size,
            frames,
        })
    }

    fn state(&self, limb: &LimbId) -> Option<SessionState> {
        lock(&self.states).get(limb.as_str()).cloned()
    }

    fn nudge(&self, limb: &LimbId, nudge: Nudge) -> Result<(), ToolError> {
        lock(&self.nudges).push((limb.to_string(), nudge));
        Ok(())
    }

    fn remote_clipboard(&self, limb: &LimbId) -> Result<Option<RemoteClip>, ToolError> {
        Ok(lock(&self.clipboards).get(limb.as_str()).cloned())
    }

    fn live(&self) -> Vec<LiveSession> {
        let unsaved = lock(&self.unsaved);
        lock(&self.live)
            .iter()
            .map(|(id, host)| LiveSession {
                limb_id: id.clone(),
                host: host.address.clone(),
                host_id: (!unsaved.contains_key(id)).then(|| host.host_id.clone()),
                port: host.port,
                protocol: host.protocol.to_string(),
                slot: 0,
                state: serde_json::json!({ "state": "connected" }),
                attached_elsewhere: false,
            })
            .collect()
    }

    /// Every session here is one "an agent opened", so a close ends it. The
    /// person's own sessions are the application's rule to keep, and that
    /// rule is tested where it lives, in the shell.
    fn close(&self, limb: &LimbId) -> Result<Option<SessionClosed>, ToolError> {
        if lock(&self.live).remove(limb.as_str()).is_none() {
            return Ok(None);
        }
        lock(&self.states).remove(limb.as_str());
        lock(&self.closed).push(limb.to_string());
        Ok(Some(SessionClosed {
            closed: true,
            why: None,
        }))
    }

    fn typing_fence(&self, limb: &LimbId) -> Option<TypingRefused> {
        lock(&self.typing_refusals).get(limb.as_str()).cloned()
    }

    fn settle_input(&self, limb: &LimbId) -> Option<InputRefused> {
        let recorder = self.recorder(limb.as_str())?;
        recorder.pump();
        let total = *lock(&recorder.presses);
        let mut refusals = lock(&self.press_refusals);
        let rule = refusals.get_mut(limb.as_str())?;
        let fresh = total.saturating_sub(rule.settled);
        rule.settled = total;
        let refused = fresh.saturating_sub(rule.allowed);
        rule.allowed = rule.allowed.saturating_sub(fresh);
        (refused > 0).then(|| InputRefused {
            code: rule.refusal.code.clone(),
            why: rule.refusal.why.clone(),
            presses_refused: refused.min(u64::from(u32::MAX)) as u32,
        })
    }

    /// One file operation against the map.
    ///
    /// The interesting behaviour is the windowing, because that is what the
    /// real sidecar does and what a test of a large file has to exercise:
    /// `Get` answers at most `length` bytes and says whether it reached the
    /// end, and `Put` truncates at offset zero and writes in place at any
    /// other offset. Everything else is a `BTreeMap`.
    fn files(&self, _limb: &LimbId, op: &FileOp) -> Result<FileOutcome, ToolError> {
        match op {
            FileOp::Home => Ok(FileOutcome::Path(FAKE_HOME.to_string())),
            FileOp::List { path } => {
                let dir = FakeSource::resolve(path);
                let prefix = format!("{dir}/");
                let entries = lock(&self.disk)
                    .iter()
                    .filter_map(|(full, bytes)| {
                        let name = full.strip_prefix(&prefix)?;
                        if name.contains('/') {
                            return None;
                        }
                        Some(FileEntry {
                            name: name.to_string(),
                            path: full.clone(),
                            is_dir: false,
                            size: bytes.len() as u64,
                            modified: Some(1),
                            mode: 0o644,
                            is_symlink: false,
                        })
                    })
                    .collect();
                Ok(FileOutcome::Listing { path: dir, entries })
            }
            FileOp::Get {
                path,
                offset,
                length,
            } => {
                let full = FakeSource::resolve(path);
                let disk = lock(&self.disk);
                let bytes = disk.get(&full).ok_or_else(|| {
                    ToolError::new(
                        crate::error::codes::BAD_REQUEST,
                        format!("no such file: {full}"),
                    )
                })?;
                let size = bytes.len() as u64;
                let from = (*offset as usize).min(bytes.len());
                let to = from.saturating_add(*length as usize).min(bytes.len());
                let window = bytes[from..to].to_vec();
                let eof = to as u64 >= size;
                Ok(FileOutcome::Window {
                    path: full,
                    offset: *offset,
                    bytes: window,
                    size,
                    eof,
                })
            }
            FileOp::Put {
                path,
                offset,
                bytes,
                mode: _,
            } => {
                let full = FakeSource::resolve(path);
                let mut disk = lock(&self.disk);
                let file = disk.entry(full.clone()).or_default();
                if *offset == 0 {
                    file.clear();
                }
                let at = *offset as usize;
                let end = at + bytes.len();
                if file.len() < end {
                    file.resize(end, 0);
                }
                file[at..end].copy_from_slice(bytes);
                Ok(FileOutcome::Wrote {
                    path: full,
                    offset: *offset,
                    written: bytes.len() as u64,
                    size: file.len() as u64,
                })
            }
            FileOp::Mkdir { path } => Ok(FileOutcome::Path(FakeSource::resolve(path))),
            FileOp::Remove { path, .. } => {
                let full = FakeSource::resolve(path);
                lock(&self.disk).remove(&full);
                Ok(FileOutcome::Path(full))
            }
            FileOp::Rename { from, to } => {
                let from = FakeSource::resolve(from);
                let to = FakeSource::resolve(to);
                let mut disk = lock(&self.disk);
                let bytes = disk.remove(&from).ok_or_else(|| {
                    ToolError::new(
                        crate::error::codes::BAD_REQUEST,
                        format!("no such file: {from}"),
                    )
                })?;
                disk.insert(to.clone(), bytes);
                Ok(FileOutcome::Path(to))
            }
        }
    }

    fn shared_lease(
        &self,
        limb: &LimbId,
        ask: LeaseAsk<'_>,
    ) -> Option<Result<serde_json::Value, ToolError>> {
        use agent_lease::{HolderKind, Party, PartyId};
        let (board, me) = self.shared.as_ref()?;
        let now = crate::clock::lease_now();
        let id = PartyId::from(me.as_str());
        let mut board = lock(board);
        let answer = match ask {
            LeaseAsk::Acquire { label, reason } => board.ask(
                limb.as_str(),
                Party::new(me.as_str(), HolderKind::Agent, label),
                reason.map(str::to_string),
                now,
            ),
            LeaseAsk::Release => board.release(limb.as_str(), &id, now),
            LeaseAsk::Status => board.status(limb.as_str(), now),
        };
        let mut json = shared_json(&answer.status, &id);
        // The person's answer, in the words the application uses for it.
        let (word, why) = match &answer.refusal {
            Some(agent_lease::LeaseError::Muted { retry_after_ms }) => (
                "muted",
                format!("the person using this machine has muted requests from agents for another {retry_after_ms} ms"),
            ),
            Some(agent_lease::LeaseError::NotNow { .. }) => (
                "not-now",
                "the person using this machine said not now".to_string(),
            ),
            _ if answer.status.dispatching(&id) => ("granted", String::new()),
            _ if answer.status.position_of(&id).is_some() && answer.status.person_holds() => (
                "waiting-for-person",
                "waiting for the person using this machine".to_string(),
            ),
            _ => ("queued", String::new()),
        };
        json["answer"] = serde_json::json!(word);
        if !why.is_empty() {
            json["why"] = serde_json::json!(why);
        }
        Some(Ok(json))
    }

    fn describe(&self) -> &'static str {
        "a fake connection with a recorder on the other end of its command channel, for proving the round trip with no server anywhere"
    }
}

/// A board's answer in the shape DeskVNCViewer's `control.*` verbs answer
/// with, the fields the plane reads.
fn shared_json(status: &agent_lease::LeaseStatus, me: &agent_lease::PartyId) -> serde_json::Value {
    let kind = |k: agent_lease::HolderKind| {
        if k.is_person() {
            "human"
        } else {
            "agent"
        }
    };
    let holder = status.holder.as_ref().map(|h| {
        serde_json::json!({
            "kind": kind(h.kind),
            "label": h.label,
            "you": &h.id == me,
            "heldForMs": h.held_for_ms,
            "idleForMs": h.idle_for_ms,
        })
    });
    let waiter = |w: &agent_lease::WaiterStatus| {
        serde_json::json!({
            "kind": kind(w.kind),
            "label": w.label,
            "you": &w.id == me,
            "waitingMs": w.waiting_ms,
        })
    };
    let why = match &status.holder {
        Some(h) if &h.id != me => format!("{} holds it", h.label),
        _ => "it is not this attachment's yet".to_string(),
    };
    serde_json::json!({
        "granted": status.dispatching(me),
        "youHold": status.held_by(me),
        "dispatching": status.dispatching(me),
        "personHolds": status.person_holds(),
        "holder": holder,
        "queue": status.queue.iter().map(waiter).collect::<Vec<_>>(),
        "preempting": status.preempting.as_ref().map(waiter),
        "yourPosition": status.position_of(me),
        "changesInMs": status.changes_in_ms,
        "why": why,
    })
}
