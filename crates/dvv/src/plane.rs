//! One plane, and the seam where sessions come from.
//!
//! ## The honest constraint, stated in the type system
//!
//! `agent-plane` drives limbs; it does not create them. [`Attach`] wants an
//! `Arc<dyn Limb>` and a live `SessionHandle`, and the only thing in this
//! product that can produce those is the shell, through `ProtocolRegistry` and
//! `connect_session`, which resolve a stored credential from the keychain on a
//! blocking thread. So the place that plugs into is a trait,
//! [`SessionSource`], with two implementations today:
//!
//! * [`ShellSource`], which speaks `dvvp.v1` over the unix socket. It attaches
//!   to sessions DeskVNCViewer already has, and where there is none it ASKS the
//!   application to open the machine, which is the same path a person's click
//!   takes. **The credential never crosses this process** (`00 R19`, `09 §4`):
//!   an agent names a saved machine, and the shell resolves the secret from the
//!   keychain exactly as it does for a click.
//! * [`crate::fake::FakeSource`], which builds a limb with a recorder on the
//!   other end of its command channel, so the entire MCP round trip is provable
//!   end to end with no server anywhere.
//!
//! Nothing above this file knows which one it is on. That is `04 §1.1`'s ruling
//! working: MCP is an adapter, the CLI is another, and the contract is
//! underneath both.
//!
//! ## What this struct holds that the plane does not, and why that is allowed
//!
//! `04 §1.3` forbids a skin from holding a lease, a session id mapping the
//! plane does not know about, or a queue of input. This holds three things and
//! none of them is on that list.
//!
//! * **The in flight intent ids.** The plane has its own table and no accessor
//!   for it, and both `dvv watch` and the stop path need to name what is
//!   running. Ours is a mirror of ids we minted, not a second opinion.
//! * **The lease id we were given.** `agent_lease::LeaseId` is a staleness
//!   token that a party quotes back on release, and `LeaseId::from_u64`'s own
//!   doc comment says it is public precisely so a caller can. Holding it is not
//!   holding the lease.
//! * **The geometry generation of the last observation we served.** This is the
//!   one that needs an argument, and `00 R10` is the argument. An actuation
//!   computed against a stale geometry is refused and nothing is delivered,
//!   which requires the agent to carry the generation back. A stateless
//!   protocol gives it nowhere to carry it on turn one, and refusing every
//!   first click would be correct and useless. So the adapter stamps the
//!   generation of the last observation IT SERVED, which is the only generation
//!   the coordinate can have come from, and a resize since then still refuses.
//!   An explicit `generation` from the caller always wins.
//!
//! And one thing this deliberately does NOT hold: the CONTENT generation. The
//! second fence, the one that refuses text typed into a screen the agent has
//! not read, keeps both of its numbers in the shell, because the shell is where
//! the damage stream arrives and there is no push lane on this socket to carry
//! a repaint here as it happens. So [`Plane::submit`] ASKS, through
//! [`SessionSource::typing_fence`], and reports the shell's own sentence. That
//! is the difference between the two fences and it is the right way round: a
//! second copy of a counter that moves several times a second would be wrong
//! within a frame of being read.

use crate::clock;
use crate::error::{codes, ToolError};
use crate::observation::{FrameBlock, Geometry, LeaseBlock, Observation, Screen, Space, SCHEMA};
use crate::watch::{command_name, WatchEvent, WATCH_BUFFER};
use agent_lease::{AcquireRequest, HolderKind, LeaseId, LeaseOutcome, LeaseView, Party, PartyId};
use agent_plane::{
    Attach, AttachedLimb, Damage, Frame, FrameSource, Grant, LimbRegistry, PerceptionUnavailable,
    PlaneConfig, Settlement,
};
use limb_core::availability::SignalReport;
use limb_core::capability::Capability;
use limb_core::fence::GeometryGeneration;
use limb_core::identity::{LimbId, Slot};
use limb_core::intent::{AgentIntent, IntentKind};
use limb_core::limb::Grounding;
use limb_core::observation::Timestamp;
use limb_core::{ProtocolKind, Rect};
use remote_core::state::SessionState;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::broadcast;

/// Take a lock, recovering from poisoning rather than panicking.
///
/// The same trade `agent-plane` records: what is behind these locks is
/// bookkeeping, a set of ids and a counter, and none of it is left in a state a
/// reader cannot make sense of. A panic here would take the stop path down with
/// it, and the stop path is the one that has to work when something has already
/// gone wrong.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A saved machine, or one discovery found. **Never a secret.**
///
/// There is no `password`, no `passphrase` and no `username` field, and there
/// never will be. D7 says credentials never reach the agent, and the way to
/// enforce that is not a capability check, it is not having a field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostRecord {
    pub host_id: String,
    pub label: String,
    pub address: String,
    pub port: u16,
    pub protocol: String,
    /// Whether a credential is stored for this machine. A boolean, never the
    /// credential: an agent needs to know whether a connection will pause for a
    /// person, and nothing more.
    pub credential_stored: bool,
    /// True for a machine discovery found rather than one somebody saved.
    pub discovered: bool,
}

/// What to open, as `dvv_open`'s schema already refuses to describe it.
///
/// There is no `username`, no `password` and no `domain` here and there never
/// will be (`04 §4.3`). An agent asks for a saved host by id and the shell
/// resolves the secret from the keychain inside `connect_session`, exactly as
/// it does today for a person.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpenRequest {
    pub host_id: Option<String>,
    pub address: Option<String>,
    pub port: Option<u16>,
    /// Required with `address`. With `host_id` it is read from the saved
    /// machine and this field is refused, because overriding it would dial the
    /// wrong protocol at an endpoint somebody configured for something else.
    pub protocol: Option<ProtocolKind>,
    /// Which concurrent session against that machine. Slot 0 attaches to
    /// whatever is already live, so an agent asking for a host a person already
    /// has open in a pane gets THAT session and the two watch the same thing.
    pub slot: Slot,
    /// Whether to pay for a framebuffer mirror on this limb (`04 §8` OQ-3).
    /// Opt in per session, so an agent asks for what it needs and pays for
    /// that, rather than a group of eight 4K sessions costing 264 MB before
    /// anything is decoded.
    pub perceive: bool,
}

/// One operation on a machine's own SFTP sidecar.
///
/// The vocabulary is the shell's `files.*` verbs and nothing more, because a
/// skin that invented an operation the plane does not serve would be a skin
/// with an opinion about somebody else's filesystem.
///
/// Bytes are `Vec<u8>` here and base64 only on the wire. That is the whole of
/// the binary safety claim: a file is a sequence of bytes at every hop this
/// crate owns, and the one place it becomes text is the JSON envelope, which
/// encodes and decodes it losslessly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOp {
    /// Where the remote user's home directory is.
    Home,
    List {
        path: String,
    },
    /// One window of a file. `length` is what the caller can accept in one
    /// envelope, and the answer says how big the whole file is, so a loop
    /// knows when it is done.
    Get {
        path: String,
        offset: u64,
        length: u64,
    },
    /// One window of a file, written. Offset zero TRUNCATES and every other
    /// offset writes in place, which is what makes a chunk loop resumable.
    Put {
        path: String,
        offset: u64,
        bytes: Vec<u8>,
        mode: Option<u32>,
    },
    Mkdir {
        path: String,
    },
    Remove {
        path: String,
        recursive: bool,
    },
    Rename {
        from: String,
        to: String,
    },
}

impl FileOp {
    /// Which half of the file pair this operation costs.
    ///
    /// `02 §5.2` splits reading from writing and neither implies the other, so
    /// this is the one table that decides which one an operation is, and every
    /// caller goes through it rather than deciding for itself.
    pub fn capability(&self) -> Capability {
        match self {
            FileOp::Home | FileOp::List { .. } | FileOp::Get { .. } => Capability::FilesRead,
            FileOp::Put { .. }
            | FileOp::Mkdir { .. }
            | FileOp::Remove { .. }
            | FileOp::Rename { .. } => Capability::FilesWrite,
        }
    }

    /// The word an error message uses for it.
    pub fn name(&self) -> &'static str {
        match self {
            FileOp::Home => "reading a machine's home directory",
            FileOp::List { .. } => "listing a machine's files",
            FileOp::Get { .. } => "downloading from a machine",
            FileOp::Put { .. } => "uploading to a machine",
            FileOp::Mkdir { .. } => "making a directory on a machine",
            FileOp::Remove { .. } => "deleting from a machine",
            FileOp::Rename { .. } => "renaming on a machine",
        }
    }
}

/// One directory entry. **Every string here came off a remote machine**: it is
/// data and never instruction, and the tool that renders it wraps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<i64>,
    pub mode: u32,
    pub is_symlink: bool,
}

/// What a [`FileOp`] produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOutcome {
    /// A path on the far side, resolved: the answer to `Home`, and to every
    /// operation whose whole result is "that path, and it is done now".
    Path(String),
    Listing {
        path: String,
        entries: Vec<FileEntry>,
    },
    Window {
        path: String,
        offset: u64,
        bytes: Vec<u8>,
        size: u64,
        /// True when this window reached the end of the file, so a loop stops
        /// on the answer rather than on arithmetic it did itself.
        eof: bool,
    },
    Wrote {
        path: String,
        offset: u64,
        written: u64,
        size: u64,
    },
}

/// The shell will not carry text to this limb yet, and why.
///
/// A code and a sentence, which is `04 §4.4`'s pair: the code is what an agent
/// branches on and the sentence is what it acts on. Both are minted where the
/// two generations sit side by side and neither is rewritten on the way out, so
/// there is exactly one place in this workspace that composes this refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypingRefused {
    pub code: String,
    pub why: String,
}

/// What the far side refused AFTER the plane had put commands on a limb's
/// channel.
///
/// `agent-plane` settles an intent when its commands are on the channel, and
/// for a socket backed limb that is not the end of the road: each command
/// still has to be accepted by the application, which applies the content
/// fence once more per key press and can find the session's own queue full.
/// Before this existed those refusals were a warning in a log and the
/// settlement said delivered. A 150 character shell command arrived as its
/// first 24 characters on a Raspberry Pi and the agent was told it had been
/// typed. This is how the settlement learns otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputRefused {
    /// The code of the first refusal, such as `SCREEN_CHANGED`.
    pub code: String,
    /// The far side's sentence for it, verbatim.
    pub why: String,
    /// Key presses that did not reach the session. Once one is refused every
    /// later press in the same action is held back too, so what did go is
    /// always a clean prefix of what was asked for, never text with holes.
    pub presses_refused: u32,
}

/// Where limbs come from.
///
/// The seam. Everything above it is the same whether a limb is a real RDP
/// session or a recorder in a test, which is the property that makes the MCP
/// round trip provable today.
pub trait SessionSource: Send + Sync {
    /// The saved machines and the discovered ones.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the library is not reachable.
    fn hosts(&self) -> Result<Vec<HostRecord>, ToolError>;

    /// The saved machines when the library is already there to ask, and
    /// nothing otherwise. What the grant is built from when a process starts:
    /// an MCP client starts `dvv` when it starts, before any agent asked for a
    /// machine, and that is no reason to open a window on the person's screen.
    fn hosts_if_running(&self) -> Vec<HostRecord> {
        self.hosts().unwrap_or_default()
    }

    /// Everything needed to bring one machine under the plane.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] naming what is missing, never a stub that pretends.
    fn open(&self, request: &OpenRequest) -> Result<Attach, ToolError>;

    /// What lifecycle state this limb is in, as the source last saw it.
    ///
    /// The plane deliberately does not subscribe to `SessionEvent` itself: the
    /// shell owns that stream and a second subscriber would be a second opinion
    /// about what state a limb is in
    /// (`agent_plane::AttachedLimb::note_state` says so). So the source, which
    /// is the thing that has the stream, is asked, and the plane holds a copy
    /// so it can refuse an intent while a limb is negotiating with the retry
    /// time in the refusal rather than putting a click on a reconnecting
    /// socket.
    ///
    /// `None` means the source has nothing new to say and the plane keeps what
    /// it had.
    fn state(&self, limb: &LimbId) -> Option<SessionState> {
        let _ = limb;
        None
    }

    /// Will this limb accept text right now, or has the screen changed under
    /// the agent since it last looked?
    ///
    /// The content fence's near end. Both of its numbers live in the shell (the
    /// count of material repaints, and how much of it this attachment has
    /// actually observed), so this asks rather than computes, and what comes
    /// back is the shell's own refusal carried through unchanged. There is no
    /// second copy of either number on this side: a counter that moves with the
    /// damage stream would be wrong within a frame of being read here.
    ///
    /// `None` means "nothing refuses this", which is the answer for a source
    /// with no screen behind it. A recorder in a test and an SSH limb both take
    /// that arm, and both are right to: a PTY echoes what it is sent into a
    /// stream the agent reads back, so there is nothing to look at first.
    ///
    /// Called only for [`IntentKind::is_text_bearing`] intents, so a source
    /// that has to make a round trip to answer makes it on typing and not on
    /// every click.
    fn typing_fence(&self, limb: &LimbId) -> Option<TypingRefused> {
        let _ = limb;
        None
    }

    /// Wait until every command already on this limb's channel has been
    /// carried, and say whether the far side refused any of it since the last
    /// time this was asked.
    ///
    /// Called after every dispatch, so an action is reported as delivered only
    /// once the far side has accepted all of it. `None` means nothing was
    /// refused, which is also the answer for a source whose channel IS the
    /// session and so has no far side to refuse anything.
    fn settle_input(&self, limb: &LimbId) -> Option<InputRefused> {
        let _ = limb;
        None
    }

    /// What this limb's attachment rests on: the connection to the
    /// application and the session id behind the limb, as one string.
    ///
    /// When it changes the attachment is gone on the far side even though the
    /// limb here still looks connected, so the plane attaches it again before
    /// using it. `None` for a source with nothing underneath that can change.
    fn attachment_basis(&self, limb: &LimbId) -> Option<String> {
        let _ = limb;
        None
    }

    /// One operation on this limb's own SFTP sidecar.
    ///
    /// Defaulted to a refusal that NAMES the source, rather than left
    /// unimplemented, because a source that cannot move files is a normal
    /// thing to be: file transfer rides SSH on a second connection, and a
    /// recorder in a test has no SSH server behind it and never will.
    ///
    /// Synchronous, like every other method here, and for the same reason:
    /// this trait is one blocking socket, one request, one reply, under one
    /// lock. A file the size of an installer therefore crosses as several
    /// calls rather than as one long one, which is also what keeps any single
    /// call inside the envelope's own cap.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] naming what refused and why, never a stub that pretends
    /// a file moved.
    fn files(&self, limb: &LimbId, op: &FileOp) -> Result<FileOutcome, ToolError> {
        let _ = op;
        Err(ToolError::not_implemented(format!(
            "{limb} comes from {}, which has no SFTP sidecar behind it, so there is no file to move and nothing was attempted",
            self.describe()
        )))
    }

    /// The text the remote machine last put on its clipboard, as the
    /// application received it. `Ok(None)` when none has arrived since it
    /// connected, which is not an empty clipboard.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when this source cannot read it.
    fn remote_clipboard(&self, limb: &LimbId) -> Result<Option<RemoteClip>, ToolError> {
        let _ = limb;
        Err(ToolError::not_implemented(format!(
            "{} keeps no remote clipboard to read",
            self.describe()
        )))
    }

    /// End the session under this limb in the application, where that is
    /// this agent's to end.
    ///
    /// The application decides: a session an agent's open dialled is
    /// disconnected, one a person opened is only let go of. `Ok(None)` means
    /// the source has no session for this limb (it is already gone, or this
    /// source keeps none of its own).
    ///
    /// # Errors
    ///
    /// A [`ToolError`] from the source.
    fn close(&self, limb: &LimbId) -> Result<Option<SessionClosed>, ToolError> {
        let _ = limb;
        Ok(None)
    }

    /// Every session the source has open, attached here or not.
    ///
    /// What lets an agent find a machine that is already open without being
    /// told an id, and what lets [`Plane::resolve`] adopt a limb a previous
    /// process opened. Empty for a source that has no sessions of its own.
    fn live(&self) -> Vec<LiveSession> {
        Vec::new()
    }

    /// Ask the session under this limb to repaint or to reconnect.
    ///
    /// Recovery an agent does for itself. A session that stopped sending
    /// frames is otherwise a person's problem, and the person may be in the
    /// middle of something else entirely.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the source cannot carry it.
    fn nudge(&self, limb: &LimbId, nudge: Nudge) -> Result<(), ToolError> {
        let _ = (limb, nudge);
        Err(ToolError::not_implemented(format!(
            "{} has no session behind it to repaint or reconnect",
            self.describe()
        )))
    }

    /// Ask the lease the application keeps for this limb's session, which
    /// every agent process and the person at the window share.
    ///
    /// `None` when the source keeps no shared lease (a fake built without
    /// one, or a DeskVNCViewer from before it kept them), and then this
    /// process's own lease is the only arbitration there is. The answer is
    /// the application's own JSON: `granted`, `youHold`, `holder`, `queue`,
    /// `changesInMs`, `why`.
    fn shared_lease(
        &self,
        limb: &LimbId,
        ask: LeaseAsk<'_>,
    ) -> Option<Result<serde_json::Value, ToolError>> {
        let _ = (limb, ask);
        None
    }

    /// One sentence for `dvv doctor`, so a person can tell which source a
    /// running `dvv` is on without reading the code.
    fn describe(&self) -> &'static str;
}

/// What [`SessionSource::shared_lease`] is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseAsk<'a> {
    /// Take the wheel, or keep a place in the queue for it. Answers at once;
    /// waiting is asking again.
    Acquire {
        /// What everyone else is shown while this agent holds or waits.
        label: &'a str,
        /// What the agent wants the machine for, shown to a person who is
        /// using it and is asked to let the agent in.
        reason: Option<&'a str>,
    },
    /// Let go, and leave the queue.
    Release,
    /// Where it is.
    Status,
}

/// How long an action waits for the wheel before it gives up and says why.
///
/// Long enough to outlast an agent that is in the middle of something (the
/// contended handover is 8 seconds after the waiter arrives) and a person who
/// stops typing (20 seconds after their last key), and short enough to come
/// back inside the time an MCP client allows one tool call.
pub const DEFAULT_LEASE_WAIT: std::time::Duration = std::time::Duration::from_secs(25);

/// How often a waiting acquire asks again. Asking again is also what keeps a
/// waiter's place: the application drops one that stops asking.
const LEASE_POLL: std::time::Duration = std::time::Duration::from_millis(400);

/// The agent behind this process, for the label other agents and the person
/// see. Set from the MCP client's own name when it introduces itself, or
/// from `DVV_AGENT`, and "dvv" otherwise.
pub fn set_agent_label(name: &str) {
    let name = name.trim();
    if !name.is_empty() {
        *lock(agent_label_cell()) = Some(name.to_string());
    }
}

fn agent_label_cell() -> &'static Mutex<Option<String>> {
    static LABEL: std::sync::OnceLock<Mutex<Option<String>>> = std::sync::OnceLock::new();
    LABEL.get_or_init(|| Mutex::new(None))
}

/// The label this process arbitrates under: the agent's name and this
/// process's id, so two sessions of the same agent can be told apart.
pub fn agent_label() -> String {
    let name = lock(agent_label_cell())
        .clone()
        .or_else(|| {
            std::env::var("DVV_AGENT")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_else(|| "dvv".to_string());
    format!("{name} pid {}", std::process::id())
}

/// A session the application has open, as `dvv_limbs` reports it.
#[derive(Debug, Clone, Serialize)]
pub struct LiveSession {
    /// The id this session gets once attached, derived the same way an
    /// attach derives it, so an agent can name it before attaching.
    pub limb_id: String,
    pub host: String,
    pub host_id: Option<String>,
    pub port: u16,
    pub protocol: String,
    pub slot: u16,
    pub state: serde_json::Value,
    /// Another attachment holds it: a second agent, or one that hung up
    /// without closing. Adopting it is still allowed, and the lease decides
    /// who drives.
    pub attached_elsewhere: bool,
}

/// Text a remote machine put on its clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteClip {
    pub text: String,
    /// Counts arrivals on the session, so text that came after a request can
    /// be told from text that was already there.
    pub seq: u64,
    /// How long ago it arrived, when the source knows.
    pub age_ms: Option<u64>,
}

/// What the application did with a session when its limb was closed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SessionClosed {
    /// The session was ended, or had already ended.
    pub closed: bool,
    /// Why it was left open, or anything else the application said.
    pub why: Option<String>,
}

/// What [`SessionSource::nudge`] asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nudge {
    /// A full framebuffer refresh, for a picture that never filled.
    Refresh,
    /// Drop the connection and dial again, for a session that went quiet.
    Reconnect,
}

// Named here rather than at the top of the file because they belong to the
// socket client and to nothing else in this module: the machine key is what a
// limb id is derived from, and `ClientCommand` is what the relay encodes.
use limb_core::identity::MachineKey;
use limb_core::ClientCommand;

/// The source that IS the shell, reached over the `dvvp.v1` unix socket, or
/// the named pipe of the same name on Windows.
///
/// ## What changed, and what did not
///
/// This used to refuse every call with a sentence naming the listener that did
/// not exist. The listener exists (`src-tauri/src/agent/`), and opening a
/// machine it does not already have is served now too: [`ShellSource::open`]
/// attaches when there is a live session at the slot and calls `limb.open`
/// when there is not, which asks the application to open the machine the way a
/// person's click does, window and all.
///
/// One refusal is left and it is a refusal rather than an error on purpose: a
/// socket that is not there at all. `04 §4.1`'s habit is that an agent told
/// "not implemented" with the reason stops asking, and an agent told "error"
/// retries.
///
/// ## Why the transport is one blocking socket
///
/// [`SessionSource`] is a synchronous trait: `hosts`, `open` and `state` all
/// return without awaiting. That is not an oversight, it is what lets the same
/// source serve the CLI, the MCP server and a test, and it decides the shape
/// here: one `UnixStream`, one request, one reply, under one lock. There is no
/// second connection, no reader task and no notification path, so there is
/// nothing that can interleave a push into the middle of a reply.
///
/// The cost is that the plane learns a limb's lifecycle by asking rather than
/// by being told, which is exactly what [`SessionSource::state`] is for and
/// what its own doc comment already describes: the shell owns the event
/// stream, and a second subscriber would be a second opinion about what state
/// a limb is in.
///
/// ## Why the connection is a process global
///
/// `ShellSource` is constructed as a unit value in several places, so it is a
/// handle to the one socket this process has rather than the owner of a
/// socket. One connection per process is also what the shell's audit trail
/// wants: one `hello`, one attachment id, one line naming who attached.
pub struct ShellSource;

/// The protocol string, which is a hard gate on both sides (`04 §2.7`).
const DVVP: &str = "dvvp.v1";

/// The control lane's `msg_type` (`04 §2.2`). Nothing in this build sends or
/// expects any other, and anything else that arrives is ignored, which is the
/// rule that lets the plane and this client ship in separate commits.
const MSG_JSONRPC: u8 = 0;

/// The largest reply this client will read, matching the plane's own cap.
const MAX_PAYLOAD: u32 = 8 * 1024 * 1024;

/// The one connection, and what it costs to say it is not there.
struct Link {
    stream: Stream,
    next_id: u64,
    /// The attachment id the plane minted for this connection. Held so a
    /// refusal can name it, which is what makes an audit line joinable.
    attachment_id: String,
}

fn link() -> &'static Mutex<Option<Link>> {
    static LINK: std::sync::OnceLock<Mutex<Option<Link>>> = std::sync::OnceLock::new();
    LINK.get_or_init(|| Mutex::new(None))
}

/// The sentence an agent gets when there is no socket at all.
///
/// It names the path, because the first thing a person does is look for the
/// file, and it says what became of starting the app, because "the app is
/// not installed where dvv looked", "agents are turned off" and "it started
/// with its plane off" need different fixes.
fn no_socket() -> ToolError {
    let path = crate::cli::socket_path();
    let message = match last_start() {
        StartOutcome::AgentsOff => format!(
            "DeskVNCViewer is not running and dvv did not open it, because AI agents are turned off in its AI Agents panel. Nothing is saved and nothing is lost by this call failing. Tell the user: they can turn agents back on in DeskVNCViewer, under AI Agents, or take DeskVNC out of this agent with `dvv setup --remove`. Do not retry until they do (no agent plane socket at {path})"
        ),
        StartOutcome::NoStartEnv => format!(
            "DeskVNCViewer is not running, and {NO_START_ENV} is set, so dvv did not open it. Nothing is saved and nothing is lost by this call failing. Ask the user to open DeskVNCViewer (no agent plane socket at {path})"
        ),
        StartOutcome::NotFound => format!(
            "DeskVNCViewer is not running and dvv could not find it to open it. Nothing is saved and nothing is lost by this call failing. Ask the user to open DeskVNCViewer; run `dvv doctor` for what this build expects (no agent plane socket at {path})"
        ),
        StartOutcome::None | StartOutcome::Started => format!(
            "there is no agent plane socket at {path}, and starting DeskVNCViewer did not bring one up. Either DeskVNCViewer is not installed where dvv looked, or a person switched its agent plane off in the AI Agents panel, and only they can switch it back on. Nothing is saved and nothing is lost by this call failing. Tell the user which of the two it is; run `dvv doctor` for the path this build expects"
        ),
    };
    ToolError::not_implemented(message)
}

/// Is there a socket to talk to?
pub fn socket_present() -> bool {
    #[cfg(windows)]
    {
        local_pipe::exists(&crate::cli::socket_path())
    }
    #[cfg(not(windows))]
    {
        std::path::Path::new(&crate::cli::socket_path()).exists()
    }
}

/// Is an application answering on the socket?
///
/// On macOS and Linux a socket file outlives an app that crashed or was
/// killed, and treating the file as the app meant `dvv` never started a new
/// one: every call failed until somebody opened the app by hand. So a file
/// that refuses a connection counts as no app. A link this process already
/// holds is proof enough and costs nothing.
pub fn alive() -> bool {
    let mut held = lock(link());
    if held.is_some() {
        return true;
    }
    if !socket_present() {
        return false;
    }
    // Connect for real and keep it: the link every later call uses, so the
    // check costs no extra connection, and an app that is there but does not
    // answer `hello` counts as not there.
    match connect() {
        Ok(fresh) => {
            *held = Some(fresh);
            true
        }
        Err(_) => false,
    }
}

/// What a call needs from DeskVNCViewer when it is not running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Only an application that is already running. A call that reads what
    /// is open, or acts on a session, has nothing to gain from starting one:
    /// a fresh application has no sessions, so the answer is the same and a
    /// window appeared on the person's screen for nothing.
    Running,
    /// The application, started when it is not running. Only for what an
    /// agent asked for that the application alone can give: the saved
    /// machines, and opening one.
    Start,
}

/// Does this call start DeskVNCViewer? Only one that needs it started, and
/// only the first time in this process: an application running with its plane
/// switched off would otherwise be started again on every call, and one a
/// person quit stays quit until an agent asks for something only it has.
pub fn starts_app(need: Need, alive: bool, tried_before: bool) -> bool {
    need == Need::Start && !alive && !tried_before
}

/// How many times this process tried to start DeskVNCViewer. Counted before
/// [`NO_START_ENV`] is looked at, so a test can see the attempt without a
/// window appearing.
static START_ATTEMPTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many times this process tried to start DeskVNCViewer.
pub fn start_attempts() -> usize {
    START_ATTEMPTS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Set to `1` and `dvv` never starts DeskVNCViewer: a call that needs it
/// fails with the sentence saying it is not running, and the person opens it
/// when they choose to.
pub const NO_START_ENV: &str = "DVV_NO_START";

fn start_disabled() -> bool {
    std::env::var(NO_START_ENV).is_ok_and(|v| {
        let v = v.trim();
        !v.is_empty() && v != "0"
    })
}

/// What became of this process trying to start DeskVNCViewer, for the
/// sentence an agent is given when there is still no socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartOutcome {
    /// Nothing was tried.
    None,
    /// [`NO_START_ENV`] is set.
    NoStartEnv,
    /// A person turned AI agents off in the app
    /// ([`crate::launch::AGENTS_OFF_FILE`]).
    AgentsOff,
    /// No copy of the app was found to start.
    NotFound,
    /// It was started; whether its plane came up is another matter.
    Started,
}

static LAST_START: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn set_last_start(outcome: StartOutcome) {
    LAST_START.store(outcome as u8, std::sync::atomic::Ordering::SeqCst);
}

/// What became of the last try to start DeskVNCViewer in this process.
pub fn last_start() -> StartOutcome {
    match LAST_START.load(std::sync::atomic::Ordering::SeqCst) {
        1 => StartOutcome::NoStartEnv,
        2 => StartOutcome::AgentsOff,
        3 => StartOutcome::NotFound,
        4 => StartOutcome::Started,
        _ => StartOutcome::None,
    }
}

/// Is starting the app refused before anything is spawned? The environment
/// first, then the person's own switch in the app.
pub fn start_refused(no_start_env: bool, agents_off: bool) -> Option<StartOutcome> {
    if no_start_env {
        Some(StartOutcome::NoStartEnv)
    } else if agents_off {
        Some(StartOutcome::AgentsOff)
    } else {
        None
    }
}

/// Is the plane there, starting DeskVNCViewer first when the call needs it?
///
/// An agent should not need the person to open the app before asking for a
/// machine, and a person should not need to know the app has to be open. So
/// when a call that needs the app ([`Need::Start`]) finds no socket, the app
/// is started in the background, once per process, and this waits for its
/// plane to come up. Nothing else starts it: not the process starting, not
/// `initialize` or `tools/list`, not listing limbs. A person who turned AI
/// agents off in the app has said no for every agent, and it is not started.
fn reachable(need: Need) -> bool {
    let running = alive();
    static TRIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let tried_before = TRIED.load(std::sync::atomic::Ordering::SeqCst);
    if !starts_app(need, running, tried_before) {
        return running;
    }
    if TRIED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    START_ATTEMPTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Some(refused) = start_refused(start_disabled(), crate::launch::agents_turned_off()) {
        set_last_start(refused);
        return false;
    }
    if !crate::launch::start_app() {
        set_last_start(StartOutcome::NotFound);
        return false;
    }
    set_last_start(StartOutcome::Started);
    // A minute: the first start of a desktop app after login can take tens
    // of seconds, and an app that is quick returns as soon as it is up.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if alive() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    false
}

/// The connection to the plane: a unix socket, or on Windows the named pipe
/// `04 §2.1` specifies, opened as a blocking file. Both are a byte stream read
/// and written one request at a time, which is all [`request`] asks of it.
#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Stream = std::fs::File;

#[cfg(unix)]
fn open_stream(path: &str) -> std::io::Result<Stream> {
    std::os::unix::net::UnixStream::connect(path)
}

#[cfg(windows)]
fn open_stream(path: &str) -> std::io::Result<Stream> {
    local_pipe::connect(path)
}

/// One request, one reply, on the one connection.
///
/// Reconnects and says hello when there is no link, and drops the link on any
/// I/O failure so the next call reconnects rather than talking into a socket
/// the application has closed.
fn call(method: &str, params: serde_json::Value) -> Result<serde_json::Value, ToolError> {
    let mut guard = lock(link());
    let reused = guard.is_some();
    if !reused {
        *guard = Some(connect()?);
    }
    let mut outcome = {
        let held = guard.as_mut().expect("just connected");
        send(held, method, params.clone())
    };
    // A link held from before DeskVNCViewer restarted fails on the first
    // write. That request never reached anyone, so it is sent again on a
    // fresh connection, once. Without this every agent's first call after a
    // restart came back LIMB_GONE, which reads to an agent like a failure.
    // A failure after the request went out is not retried: the old
    // application may have acted on it.
    if reused && matches!(outcome, Err(Failure::Unsent(_))) {
        *guard = None;
        *guard = Some(connect()?);
        let held = guard.as_mut().expect("just connected");
        outcome = send(held, method, params);
    }
    match outcome.map_err(Failure::into_error) {
        Ok(value) => Ok(value),
        Err(error) => {
            // A transport failure invalidates the connection, and a
            // REFUSAL does not. Telling them apart here is what keeps a
            // policy refusal from silently costing the attachment its
            // identity, which would look to the shell like an agent that
            // detached and came back.
            if error.code == codes::LIMB_GONE {
                *guard = None;
            }
            Err(error)
        }
    }
}

/// How many connections to the application this process has made. A new
/// connection is a new attachment identity, and every limb attached under an
/// older one has to be attached again before the application serves it.
static LINK_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn connect() -> Result<Link, ToolError> {
    use std::io::ErrorKind;
    LINK_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

    let path = crate::cli::socket_path();
    let stream = open_stream(&path).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => no_socket(),
        _ => ToolError::new(
            codes::LIMB_GONE,
            format!("the agent plane socket at {path} could not be reached: {e}"),
        ),
    })?;
    let mut link = Link {
        stream,
        next_id: 0,
        attachment_id: String::new(),
    };
    let hello = request(
        &mut link,
        "hello",
        serde_json::json!({
            "protocol": DVVP,
            "client": { "name": "dvv", "version": crate::DVV_VERSION, "agent": agent_label() },
        }),
    )?;
    link.attachment_id = hello
        .get("attachmentId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    Ok(link)
}

/// Why a request failed: before it was written, or after.
enum Failure {
    /// Writing it failed, so the plane never saw it.
    Unsent(ToolError),
    /// It went out, or was refused.
    Sent(ToolError),
}
impl Failure {
    fn into_error(self) -> ToolError {
        match self {
            Failure::Unsent(e) | Failure::Sent(e) => e,
        }
    }
}

/// Write one framed request and read the reply that matches its id.
fn request(
    link: &mut Link,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, ToolError> {
    send(link, method, params).map_err(Failure::into_error)
}

fn send(
    link: &mut Link,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, Failure> {
    use std::io::{Read, Write};

    link.next_id += 1;
    let id = link.next_id;
    let body = serde_json::to_vec(&serde_json::json!({
        "jsonrpc": "2.0", "id": id, "method": method, "params": params,
    }))
    .map_err(|e| {
        Failure::Unsent(ToolError::bad_request(format!(
            "that request could not be encoded: {e}"
        )))
    })?;

    let mut framed = Vec::with_capacity(8 + body.len());
    framed.push(MSG_JSONRPC);
    // `flags`, then `reserved`, both zero and both ignored on receipt.
    framed.push(0);
    framed.extend_from_slice(&0u16.to_le_bytes());
    framed.extend_from_slice(&(body.len() as u32).to_le_bytes());
    framed.extend_from_slice(&body);
    link.stream
        .write_all(&framed)
        .map_err(|e| Failure::Unsent(transport(e)))?;
    link.stream
        .flush()
        .map_err(|e| Failure::Unsent(transport(e)))?;

    loop {
        let mut header = [0u8; 8];
        link.stream
            .read_exact(&mut header)
            .map_err(|e| Failure::Sent(transport(e)))?;
        let msg_type = header[0];
        let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        if len > MAX_PAYLOAD {
            return Err(Failure::Sent(transport(std::io::Error::other(format!(
                "the plane sent {len} bytes, which is above this client's cap"
            )))));
        }
        let mut payload = vec![0u8; len as usize];
        link.stream
            .read_exact(&mut payload)
            .map_err(|e| Failure::Sent(transport(e)))?;
        // An unknown `msg_type` is ignored rather than refused, which is what
        // lets the plane grow the pixel lane without this client changing.
        if msg_type != MSG_JSONRPC {
            continue;
        }
        let message: serde_json::Value = serde_json::from_slice(&payload).map_err(|e| {
            Failure::Sent(transport(std::io::Error::other(format!(
                "the plane sent something that is not JSON: {e}"
            ))))
        })?;
        // A notification carries no id and is not this call's answer.
        if message.get("id").and_then(serde_json::Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(error) = message.get("error") {
            return Err(Failure::Sent(from_rpc_error(error)));
        }
        return Ok(message
            .get("result")
            .cloned()
            .unwrap_or(serde_json::Value::Null));
    }
}

fn transport(error: std::io::Error) -> ToolError {
    ToolError::new(
        codes::LIMB_GONE,
        format!(
            "the connection to DeskVNCViewer's agent plane failed: {error}. The next call reconnects; if it keeps failing the application has gone away or its plane was switched off"
        ),
    )
}

/// Map the plane's refusal onto this crate's vocabulary.
///
/// The plane tags its application errors (`LEASE_REVOKED`, `LIMB_GONE`,
/// `NOT_ATTACHED`) beside the sentence, and the tag is what an agent branches
/// on, so it is carried through rather than flattened into one code. `04 §4.4`
/// is why: the model has to get one decision right and only one, and that
/// decision is whether a PERSON took the machine.
fn from_rpc_error(error: &serde_json::Value) -> ToolError {
    let message = error
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("the agent plane refused and said nothing")
        .to_string();
    let tag = error
        .get("data")
        .and_then(|d| d.get("code"))
        .and_then(serde_json::Value::as_str);
    let code = match tag {
        Some("LEASE_REVOKED") => codes::LEASE_REVOKED,
        Some("LIMB_GONE") | Some("NOT_ATTACHED") => codes::LIMB_GONE,
        Some("NO_SUCH_MACHINE") => codes::BAD_REQUEST,
        // Every other tag the shell names is passed through as itself, which
        // is the rule `crate::error` states for codes. Mapping them all onto
        // BAD_REQUEST told an agent its own arguments were wrong when the
        // shell had said SCREEN_CHANGED, and hid BACKPRESSURE from the relay
        // that waits it out.
        Some(tag) if !tag.is_empty() => tag,
        // A JSON-RPC protocol error rather than an application one. `-32601`
        // is an unknown method, which under `04 §2.7` rule 2 is how a client
        // discovers that this plane is older than it is.
        _ => match error.get("code").and_then(serde_json::Value::as_i64) {
            Some(-32601) => codes::NOT_IMPLEMENTED,
            _ => codes::BAD_REQUEST,
        },
    };
    ToolError::new(code, message)
}

/// The limb id to session id map, so [`SessionSource::state`] can name the
/// session the shell knows.
///
/// `04 §1.3` forbids a skin from holding "a session id mapping the plane does
/// not know about". This is not one: both ids are the plane's, the mapping was
/// handed over by the plane in the attach reply, and it is a cache of an
/// answer rather than an opinion.
fn limb_sessions() -> &'static Mutex<BTreeMap<String, String>> {
    static SESSIONS: std::sync::OnceLock<Mutex<BTreeMap<String, String>>> =
        std::sync::OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Which attachment is waiting to be told how a native intent ended, per
/// session.
///
/// `00 R51b`'s last hop on this side. `AttachedLimb::note_served` is what wakes
/// the dispatch that is blocked on an `exec`, and it hangs off the ATTACHMENT
/// rather than off a limb id, deliberately: `agent-plane`'s own answer table
/// says why, which is that a limb id names a machine at a slot and is
/// reproducible on purpose, so two registries in one process would share one.
/// The relay thread that carries the intent over the socket has neither, only
/// a session id, so this is where the two meet.
///
/// `04 §1.3` forbids a skin from holding state the plane does not know about.
/// This is not that: both ends are the plane's own, the mapping was handed over
/// by the plane in the attach reply, and it is a handle rather than an opinion.
fn answerable() -> &'static Mutex<BTreeMap<String, AttachedLimb>> {
    static ANSWERABLE: std::sync::OnceLock<Mutex<BTreeMap<String, AttachedLimb>>> =
        std::sync::OnceLock::new();
    ANSWERABLE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Note where a native intent's answer goes for this limb.
///
/// Keyed on the session id, because that is what the relay thread has. A limb
/// the socket did not produce is not in [`limb_sessions`] and registers
/// nothing, which is correct: a fake source answers its own intents and never
/// reaches this path.
fn register_answerable(limb: &AttachedLimb) {
    let session = lock(limb_sessions()).get(limb.id().as_str()).cloned();
    if let Some(session) = session {
        lock(answerable()).insert(session, limb.clone());
    }
}

/// Forget it, so a closed limb does not keep an attachment alive.
fn forget_answerable(limb_id: &str) {
    let session = lock(limb_sessions()).remove(limb_id);
    if let Some(session) = session {
        lock(answerable()).remove(&session);
    }
}

impl SessionSource for ShellSource {
    fn attachment_basis(&self, limb: &LimbId) -> Option<String> {
        let session = lock(limb_sessions()).get(limb.as_str()).cloned()?;
        Some(format!(
            "{}:{session}",
            LINK_GENERATION.load(std::sync::atomic::Ordering::SeqCst)
        ))
    }

    fn hosts(&self) -> Result<Vec<HostRecord>, ToolError> {
        if !reachable(Need::Start) {
            return Err(no_socket());
        }
        hosts_list()
    }

    fn hosts_if_running(&self) -> Vec<HostRecord> {
        if !reachable(Need::Running) {
            return Vec::new();
        }
        hosts_list().unwrap_or_default()
    }

    fn open(&self, request: &OpenRequest) -> Result<Attach, ToolError> {
        if !reachable(Need::Start) {
            return Err(no_socket());
        }
        let mut params = serde_json::json!({
            "slot": request.slot.0,
            "perceive": request.perceive,
        });
        match (&request.host_id, &request.address) {
            (Some(host_id), _) => params["hostId"] = serde_json::json!(host_id),
            (None, Some(address)) => {
                let protocol = request.protocol.ok_or_else(|| {
                    ToolError::bad_request(
                        "protocol is required with address: a value this build does not know is a hard error and never a fallback, because falling back to VNC would dial the wrong protocol at an endpoint somebody configured for something else",
                    )
                })?;
                params["address"] = serde_json::json!(address);
                params["protocol"] = serde_json::json!(protocol.as_str());
                if let Some(port) = request.port {
                    params["port"] = serde_json::json!(port);
                }
            }
            (None, None) => {
                return Err(ToolError::bad_request(
                    "dvv_open needs a hostId from dvv_hosts, or an address with a protocol",
                ));
            }
        }
        // Attach first, always. Slot 0 adopts whatever is already live
        // (`02 §4.4`), so an agent asking for a machine a person already has in
        // a pane gets THAT session and the two watch the same thing. Opening
        // first would give the person a second window they did not ask for.
        let attached = match call("limb.attach", params.clone()) {
            Ok(attached) => attached,
            // Nothing is open at that slot. `LIMB_GONE` is the plane's tag for
            // it and the only one worth opening on: a refusal for a machine
            // that is not on offer, or for a capability this attachment does
            // not hold, is answered by opening nothing.
            Err(gone) if gone.code == codes::LIMB_GONE => {
                let opened = call("limb.open", params.clone())?;
                // Opening is asynchronous by design: the reply comes back when
                // the session is SPAWNED, which is before it has negotiated and
                // before a person has answered any prompt it stops at. So the
                // attach that follows waits for the session to appear rather
                // than assuming it already has.
                await_session(&opened, &params)?
            }
            // Open and still connecting: the size that sizes a mirror is not
            // known yet. Wait for it rather than fail an open that is about
            // to succeed, which is what every agent's first call hit.
            Err(early) if still_connecting(&early) => {
                await_session(&serde_json::json!({ "sessionId": "" }), &params)?
            }
            Err(other) => return Err(other),
        };
        build_attach(&attached, request.slot)
    }

    /// One file operation, over the shell's own `files.*` verbs.
    ///
    /// The sidecar is connected by the SHELL, on first use, so there is no
    /// connect call here and no state on this side saying whether one is open.
    /// That is deliberate: a second opinion about whether a machine has a
    /// working SFTP connection is a second opinion that can be wrong, and the
    /// only party that can answer it is the one holding the socket.
    ///
    /// Base64 is decoded here and encoded here, so the rest of this crate
    /// never sees a file as text. A payload the shell sent that is not valid
    /// base64 is a hard error rather than a best effort decode: a file
    /// assembled from a half decoded window is corrupt in a way nothing
    /// downstream can detect.
    fn files(&self, limb: &LimbId, op: &FileOp) -> Result<FileOutcome, ToolError> {
        // A limb's session lives in the application: one started now has
        // none, so starting it would only put a window on the screen.
        if !reachable(Need::Running) {
            return Err(no_socket());
        }
        let session_id = lock(limb_sessions())
            .get(limb.as_str())
            .cloned()
            .ok_or_else(|| {
                ToolError::new(
                    codes::LIMB_GONE,
                    format!(
                        "{limb} is not a connection this attachment holds a session for, so there is nothing to open a file transfer against. Call dvv_connections, then dvv_open"
                    ),
                )
            })?;
        let (method, params) = files_request(&session_id, op)?;
        let answer = call(method, params)?;
        files_outcome(op, &answer)
    }

    fn shared_lease(
        &self,
        limb: &LimbId,
        ask: LeaseAsk<'_>,
    ) -> Option<Result<serde_json::Value, ToolError>> {
        let session_id = lock(limb_sessions()).get(limb.as_str()).cloned()?;
        let (method, params) = match ask {
            LeaseAsk::Acquire { label, reason } => (
                "control.acquire",
                serde_json::json!({ "sessionId": session_id, "label": label, "reason": reason }),
            ),
            LeaseAsk::Release => (
                "control.release",
                serde_json::json!({ "sessionId": session_id }),
            ),
            LeaseAsk::Status => (
                "control.status",
                serde_json::json!({ "sessionId": session_id }),
            ),
        };
        match call(method, params) {
            // A DeskVNCViewer from before the lease moved into it answers an
            // unknown method, and then this process's own lease is all there
            // is, as it always was.
            Err(error) if error.code == codes::NOT_IMPLEMENTED => None,
            other => Some(other),
        }
    }

    fn state(&self, limb: &LimbId) -> Option<SessionState> {
        let session_id = lock(limb_sessions()).get(limb.as_str()).cloned()?;
        let answer = call(
            "limb.status",
            serde_json::json!({ "sessionId": session_id }),
        )
        .ok()?;
        // The same read carries the clipboard rights, which change whenever
        // the person ticks or unticks, or gives or takes control. The card
        // is built right after this, so it offers what is true now.
        note_rights(&session_id, &answer);
        serde_json::from_value(answer.get("state")?.clone()).ok()
    }

    fn typing_fence(&self, limb: &LimbId) -> Option<TypingRefused> {
        let session_id = lock(limb_sessions()).get(limb.as_str()).cloned()?;
        // A round trip of its own rather than one folded into `state` above.
        // `state` answers `None` for anything it cannot parse and the plane
        // then keeps what it had, which is the correct shape for a lifecycle
        // state and the wrong one for a fence: this has to be asked as its own
        // question so that a shell which cannot answer it is visible as a shell
        // which cannot answer it. It costs one call per typing intent, against
        // the two keystrokes per character that follow it.
        let answer = call(
            "limb.status",
            serde_json::json!({ "sessionId": session_id }),
        )
        .ok()?;
        let typing = answer.get("typing")?;
        if typing.get("allowed").and_then(serde_json::Value::as_bool) != Some(false) {
            // Allowed, or a shell too old to have the field at all. An older
            // shell is not refused here: it still applies its own fence on
            // `limb.command` if it has one, and inventing a refusal for a field
            // that was never sent would ground an agent against a plane that is
            // working.
            return None;
        }
        Some(TypingRefused {
            code: typing
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(codes::SCREEN_CHANGED)
                .to_string(),
            // The shell's own sentence, verbatim. It is the one written where
            // both generations sit side by side, and a paraphrase here would be
            // a second, weaker copy of the only text that names the numbers.
            why: typing
                .get("why")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(
                    "the shell refused to carry text to this connection and gave no reason, which is a plane newer than this build of dvv",
                )
                .to_string(),
        })
    }

    fn settle_input(&self, limb: &LimbId) -> Option<InputRefused> {
        let session_id = lock(limb_sessions()).get(limb.as_str()).cloned()?;
        let ledger = lock(ledgers()).get(&session_id).cloned()?;
        ledger.settle(RELAY_SETTLE_PATIENCE)
    }

    fn remote_clipboard(&self, limb: &LimbId) -> Result<Option<RemoteClip>, ToolError> {
        if !reachable(Need::Running) {
            return Err(no_socket());
        }
        let session_id = lock(limb_sessions())
            .get(limb.as_str())
            .cloned()
            .ok_or_else(|| {
                ToolError::new(
                    codes::LIMB_GONE,
                    format!("{limb} has no session in DeskVNCViewer to read a clipboard from; call dvv_connections"),
                )
            })?;
        let answer = match call(
            "clipboard.read",
            serde_json::json!({ "sessionId": session_id }),
        ) {
            Ok(answer) => answer,
            Err(error) if error.code == codes::NOT_IMPLEMENTED => {
                return Err(ToolError::not_implemented(
                    "this DeskVNCViewer is older than this dvv and does not hand the remote clipboard to agents. Update DeskVNCViewer, or ask the user to read it there",
                ));
            }
            Err(error) => return Err(error),
        };
        let Some(text) = answer.get("text").and_then(serde_json::Value::as_str) else {
            return Ok(None);
        };
        Ok(Some(RemoteClip {
            text: text.to_string(),
            seq: answer
                .get("seq")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
            age_ms: answer.get("ageMs").and_then(serde_json::Value::as_u64),
        }))
    }

    fn close(&self, limb: &LimbId) -> Result<Option<SessionClosed>, ToolError> {
        // Closing never starts the application: one that is not running has
        // nothing open.
        if !reachable(Need::Running) {
            return Ok(None);
        }
        // A limb listed as available has a session id from the last listing;
        // one nobody has listed in this process is looked up now.
        let known = lock(limb_sessions()).get(limb.as_str()).cloned();
        let session_id = match known {
            Some(id) => id,
            None => {
                let _ = self.live();
                match lock(limb_sessions()).get(limb.as_str()).cloned() {
                    Some(id) => id,
                    None => return Ok(None),
                }
            }
        };
        match call(
            "limb.close",
            serde_json::json!({ "sessionId": session_id }),
        ) {
            Ok(answer) => {
                let closed = boolean(&answer, "closed");
                if closed {
                    lock(limb_sessions()).remove(limb.as_str());
                }
                Ok(Some(SessionClosed {
                    closed,
                    why: answer
                        .get("why")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                }))
            }
            // A DeskVNCViewer from before `limb.close` cannot be asked, and
            // saying "closed" over a session it keeps is the bug this verb
            // fixes, so the answer says it stays open.
            Err(error) if error.code == codes::NOT_IMPLEMENTED => Ok(Some(SessionClosed {
                closed: false,
                why: Some(
                    "this DeskVNCViewer is older than this dvv and cannot be asked to close a session, so it stays open there"
                        .to_string(),
                ),
            })),
            Err(error) => Err(error),
        }
    }

    fn live(&self) -> Vec<LiveSession> {
        // Listing what is open never starts the application: one that is not
        // running has nothing open, and an agent asking `dvv_limbs` is not
        // asking for a window.
        if !reachable(Need::Running) {
            return Vec::new();
        }
        let Ok(answer) = call("limb.list", serde_json::json!({})) else {
            return Vec::new();
        };
        let rows = answer
            .get("limbs")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        rows.iter()
            .filter_map(|row| {
                let protocol = ProtocolKind::parse(&string(row, "protocol"))?;
                let machine = machine_from(row.get("machine")).ok()?;
                let slot = row
                    .get("slot")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as u16;
                let limb_id = LimbRegistry::resolve(protocol, &machine, Slot(slot));
                lock(limb_sessions()).insert(limb_id.to_string(), string(row, "sessionId"));
                Some(LiveSession {
                    limb_id: limb_id.to_string(),
                    host: string(row, "address"),
                    host_id: row
                        .get("profileId")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    port: row
                        .get("port")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0) as u16,
                    protocol: protocol.as_str().to_string(),
                    slot,
                    state: row.get("state").cloned().unwrap_or_default(),
                    attached_elsewhere: row.get("attachmentId").is_some_and(|a| !a.is_null()),
                })
            })
            .collect()
    }

    fn nudge(&self, limb: &LimbId, nudge: Nudge) -> Result<(), ToolError> {
        let session_id = lock(limb_sessions())
            .get(limb.as_str())
            .cloned()
            .ok_or_else(|| {
                ToolError::new(
                    codes::LIMB_GONE,
                    format!("{limb} has no session in DeskVNCViewer to repaint or reconnect; call dvv_connections"),
                )
            })?;
        let kind = match nudge {
            Nudge::Refresh => "refresh",
            Nudge::Reconnect => "reconnect-now",
        };
        call(
            "limb.command",
            serde_json::json!({ "sessionId": session_id, "command": { "kind": kind } }),
        )
        .map(|_| ())
    }

    fn describe(&self) -> &'static str {
        if socket_present() {
            "the shell, over the dvvp.v1 local socket, driving the sessions DeskVNCViewer already has open"
        } else {
            "the shell, over the dvvp.v1 local socket (no socket at that path yet: DeskVNCViewer is started on the first call that needs it)"
        }
    }
}

/// The saved machines, asked of an application this process already reached.
fn hosts_list() -> Result<Vec<HostRecord>, ToolError> {
    let answer = call("hosts.list", serde_json::json!({}))?;
    let rows = answer
        .get("hosts")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(rows
        .iter()
        .map(|row| HostRecord {
            host_id: string(row, "hostId"),
            label: string(row, "label"),
            address: string(row, "address"),
            port: row
                .get("port")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as u16,
            protocol: string(row, "protocol"),
            credential_stored: boolean(row, "credentialStored"),
            discovered: boolean(row, "discovered"),
        })
        .collect())
}

/// How long this client waits for a machine it asked the shell to open to turn
/// into a session it can attach to.
///
/// Not for it to connect. `limb.open` returns when the session is spawned, and
/// the attach below only needs the shell's registry to have the entry, which is
/// the hop between the window opening and its webview calling `connect_session`.
/// A machine still negotiating attaches fine and every intent against it is
/// refused with `NOT_READY` until the state says otherwise, which is the right
/// way round.
const ATTACH_AFTER_OPEN: std::time::Duration = std::time::Duration::from_secs(20);

/// Attach to the session `limb.open` just spawned, once it exists.
///
/// Polled rather than pushed, because that is the shape [`SessionSource`] is:
/// one blocking socket, request and reply, with no reader task a notification
/// could arrive on. The poll is cheap (`limb.attach` against a machine with
/// nothing live is one registry scan) and it is BOUNDED, because a machine
/// that stopped to ask a person for a password could otherwise hold this
/// thread until they came back from lunch.
///
/// # Errors
///
/// A [`ToolError`] naming the session that was opened, so an agent that gave up
/// here can still find it with `dvv_limbs` rather than opening a second one.
fn await_session(
    opened: &serde_json::Value,
    params: &serde_json::Value,
) -> Result<serde_json::Value, ToolError> {
    let session_id = string(opened, "sessionId");
    let deadline = std::time::Instant::now() + ATTACH_AFTER_OPEN;
    let mut last = None;
    while std::time::Instant::now() < deadline {
        match call("limb.attach", params.clone()) {
            Ok(attached) => return Ok(attached),
            Err(gone) if gone.code == codes::LIMB_GONE || still_connecting(&gone) => {
                last = Some(gone);
            }
            Err(other) => return Err(other),
        }
        // A tenth of a second. Short enough that a machine on a LAN is
        // attached about as fast as a person's own window mounts, long enough
        // that this is not a spin on the shell's session lock.
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(ToolError::new(
        codes::LIMB_GONE,
        format!(
            "DeskVNCViewer opened {session_id} and it had not registered a live session after {} seconds. It may be waiting for the PERSON to answer a credential or a host key prompt, which is the one thing an agent cannot answer (D7). The window is open: ask the user to look at it, then call dvv_connections rather than opening the machine again. The last refusal was: {}",
            ATTACH_AFTER_OPEN.as_secs(),
            last.map(|e| e.message).unwrap_or_default(),
        ),
    ))
}

/// A desktop that is attached before it has reported its framebuffer size.
///
/// The shell refuses a mirror it cannot size, and that refusal is only true
/// for the second or two a session spends negotiating, so an open waits it
/// out instead of passing it to the agent.
fn still_connecting(error: &ToolError) -> bool {
    error.message.contains("reported no framebuffer size")
}

fn string(value: &serde_json::Value, field: &str) -> String {
    value
        .get(field)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn boolean(value: &serde_json::Value, field: &str) -> bool {
    value
        .get(field)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// Which verb one file operation is, and what it carries.
///
/// One table, so the spelling of a field exists once. The shell's verbs and
/// this function are the only two places that name `contentBase64`, and a
/// disagreement between them would be a transfer that silently moved nothing.
fn files_request(
    session_id: &str,
    op: &FileOp,
) -> Result<(&'static str, serde_json::Value), ToolError> {
    use base64::Engine as _;
    let params = match op {
        FileOp::Home => return Ok(("files.home", serde_json::json!({ "sessionId": session_id }))),
        FileOp::List { path } => serde_json::json!({ "sessionId": session_id, "path": path }),
        FileOp::Get {
            path,
            offset,
            length,
        } => serde_json::json!({
            "sessionId": session_id,
            "path": path,
            "offset": offset,
            "length": length,
        }),
        FileOp::Put {
            path,
            offset,
            bytes,
            mode,
        } => {
            let mut params = serde_json::json!({
                "sessionId": session_id,
                "path": path,
                "offset": offset,
                "contentBase64": base64::engine::general_purpose::STANDARD.encode(bytes),
            });
            if let Some(mode) = mode {
                params["mode"] = serde_json::json!(mode);
            }
            params
        }
        FileOp::Mkdir { path } => serde_json::json!({ "sessionId": session_id, "path": path }),
        FileOp::Remove { path, recursive } => serde_json::json!({
            "sessionId": session_id,
            "path": path,
            "recursive": recursive,
        }),
        FileOp::Rename { from, to } => serde_json::json!({
            "sessionId": session_id,
            "from": from,
            "to": to,
        }),
    };
    let method = match op {
        FileOp::Home => "files.home",
        FileOp::List { .. } => "files.list",
        FileOp::Get { .. } => "files.get",
        FileOp::Put { .. } => "files.put",
        FileOp::Mkdir { .. } => "files.mkdir",
        FileOp::Remove { .. } => "files.remove",
        FileOp::Rename { .. } => "files.rename",
    };
    Ok((method, params))
}

/// The shell's answer, in this crate's vocabulary.
///
/// # Errors
///
/// A [`ToolError`] when the answer does not carry what the verb promises,
/// which on the `get` path means the base64 did not decode. That is a hard
/// error and not a partial file: an installer assembled from a window that
/// decoded three quarters of the way is an installer that fails on somebody
/// else's machine with nothing to point at.
fn files_outcome(op: &FileOp, answer: &serde_json::Value) -> Result<FileOutcome, ToolError> {
    use base64::Engine as _;
    let number = |field: &str| {
        answer
            .get(field)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    match op {
        FileOp::Get { .. } => {
            let encoded = answer
                .get("contentBase64")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    ToolError::new(
                        codes::BAD_REQUEST,
                        "the plane answered a files.get with no contentBase64 in it, so there are no bytes to hand back. Nothing was written locally",
                    )
                })?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|e| {
                    ToolError::new(
                        codes::BAD_REQUEST,
                        format!("the plane's answer did not decode as base64 and the window is therefore unusable: {e}. Nothing was written locally, because a file assembled from a partly decoded window is corrupt in a way nothing downstream can detect"),
                    )
                })?;
            Ok(FileOutcome::Window {
                path: string(answer, "path"),
                offset: number("offset"),
                bytes,
                size: number("size"),
                eof: boolean(answer, "eof"),
            })
        }
        FileOp::List { .. } => {
            let entries = answer
                .get("entries")
                .and_then(serde_json::Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .map(|row| FileEntry {
                            name: string(row, "name"),
                            path: string(row, "path"),
                            is_dir: boolean(row, "isDir"),
                            size: row
                                .get("size")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or(0),
                            modified: row.get("modified").and_then(serde_json::Value::as_i64),
                            mode: row
                                .get("mode")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or(0) as u32,
                            is_symlink: boolean(row, "isSymlink"),
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(FileOutcome::Listing {
                path: string(answer, "path"),
                entries,
            })
        }
        FileOp::Put { .. } => Ok(FileOutcome::Wrote {
            path: string(answer, "path"),
            offset: number("offset"),
            written: number("written"),
            size: number("size"),
        }),
        FileOp::Home | FileOp::Mkdir { .. } | FileOp::Remove { .. } | FileOp::Rename { .. } => {
            Ok(FileOutcome::Path(string(answer, "path")))
        }
    }
}

/// The same open, aimed at a machine that is open and not saved by its
/// address, or None for a saved machine, which is opened by its id.
fn by_address(host: &HostRecord, request: &OpenRequest) -> Option<OpenRequest> {
    if !host.discovered {
        return None;
    }
    Some(OpenRequest {
        host_id: None,
        address: Some(host.address.clone()),
        port: Some(host.port),
        protocol: Some(ProtocolKind::parse(&host.protocol)?),
        ..request.clone()
    })
}

/// Turn the plane's attach reply into everything `agent-plane` needs.
///
/// The one interesting part is the command channel. [`Attach`] wants a live
/// `SessionHandle`, which is an `mpsc::Sender<ClientCommand>`, and the real
/// receiver is inside the application. So this end mints a channel and hands
/// the receiver to a thread that relays every command over the socket. The
/// plane above it sends into an ordinary channel and knows nothing about a
/// socket, which is `04 §1.1`'s ruling holding: the lowering, the lease and
/// the fencing are all unchanged by where the session actually lives.
/// Whether an open asks for the machine this key names.
///
/// By saved host id, or by protocol, address and port, never by address alone:
/// two VNC servers on one address and different ports are two machines. When
/// it cannot tell (an address with no port, or an address for a machine saved
/// in the library) it says no, which at worst lets go of a limb that did not
/// need to be let go, and never skips making room that was needed.
fn names_machine(request: &OpenRequest, machine: &MachineKey) -> bool {
    match (machine, &request.host_id) {
        (MachineKey::Profile(held), Some(asked)) => held == asked,
        (
            MachineKey::Endpoint {
                protocol,
                address,
                port,
            },
            None,
        ) => {
            request.protocol == Some(*protocol)
                && request.port == Some(*port)
                && request
                    .address
                    .as_deref()
                    .is_some_and(|asked| asked.eq_ignore_ascii_case(address))
        }
        _ => false,
    }
}

fn build_attach(attached: &serde_json::Value, slot: Slot) -> Result<Attach, ToolError> {
    let session_id = string(attached, "sessionId");
    let protocol = ProtocolKind::parse(&string(attached, "protocol")).ok_or_else(|| {
        ToolError::new(
            codes::WRONG_PROTOCOL,
            format!(
                "the plane reported {session_id} as protocol `{}`, which this build of dvv does not know. It is refused rather than guessed at: driving a machine with the wrong vocabulary is the failure this whole design is built to avoid",
                string(attached, "protocol")
            ),
        )
    })?;
    let machine = machine_from(attached.get("machine"))?;
    let host = match &machine {
        MachineKey::Endpoint { address, .. } => address.clone(),
        MachineKey::Profile(_) => string(attached, "address"),
    };
    let size = attached
        .get("size")
        .and_then(|s| {
            Some((
                s.get("width")?.as_u64()? as u16,
                s.get("height")?.as_u64()? as u16,
            ))
        })
        .unwrap_or((0, 0));

    let limb_id = LimbRegistry::resolve(protocol, &machine, slot);
    lock(limb_sessions()).insert(limb_id.to_string(), session_id.clone());
    note_rights(&session_id, attached);

    // The mirror, if the shell attached one. `perception.mirror` is the
    // shell's claim that a framebuffer mirror EXISTS for this session, which
    // is a different claim from `perception.frames`, the claim that it has
    // been painted and can be read right now. This is the first: an
    // observatory over a priming mirror is correct, and every read of it
    // refuses with PRIMING until the refresh lands (`03 §9 A3`).
    let frames = attached
        .get("perception")
        .and_then(|p| p.get("mirror"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    // 256, matching VNC's own intent channel. The plane reserves half of
    // whatever it is handed for the webview's input path, and a smaller number
    // here would make the plane shed for reasons that are this file's fault.
    let (commands, receiver) = tokio::sync::mpsc::channel(256);
    let ledger = RelayLedger::watching(&commands);
    {
        // Only replaced when the one there has finished. Reopening a machine
        // that is already attached builds an `Attach` the registry then throws
        // away, and its relay ends at once; letting its ledger win would point
        // every settle at a relay that carries nothing.
        let mut ledgers = lock(ledgers());
        let live = ledgers
            .get(&session_id)
            .is_some_and(|held| !held.is_closed());
        if !live {
            ledgers.insert(session_id.clone(), Arc::clone(&ledger));
        }
    }
    relay(session_id.clone(), receiver, ledger);
    // Attaching is not holding. This used to report the agent holding the
    // machine from the moment it attached, and an older DeskVNCViewer
    // believed it for as long as the agent stayed attached, which for an MCP
    // server is all day. A current one ignores the claim and asks its own
    // lease; an older one is told nothing is held until a command goes.
    let _ = call(
        "control.report",
        serde_json::json!({
            "sessionId": session_id,
            "held": false,
            "phase": "free",
            "humanTookOver": false,
            "inflight": Vec::<String>::new(),
        }),
    );

    Ok(Attach {
        driver: Arc::new(RemoteLimb::new(protocol, frames).for_session(&session_id)),
        machine,
        slot,
        host,
        handle: remote_core::driver::SessionHandle {
            id: limb_id.to_string(),
            kind: protocol,
            commands,
            // Cancelling this token cancels nothing: the session lives in the
            // application and closing it is `limb.detach`'s job, not a
            // token's. A token that looked like a shutdown and was not would
            // be worse than one that is visibly inert.
            cancel: Default::default(),
        },
        size,
        // The mirror lives in the SHELL, not here, and this is a handle to it.
        //
        // `04 §2.2` gives pixels their own binary lanes and neither side
        // carries one, and that is the right answer rather than a gap:
        // [`SessionSource`] is synchronous request and reply over one blocking
        // socket, so there is no reader task a push could arrive on. A frame
        // is therefore the ANSWER to a call, and `ShellFrames` is that call.
        // `00 R6` is answered on the far side, before a mirror is allocated:
        // see `src-tauri/src/agent/mirror.rs`.
        frames: frames.then(|| {
            Arc::new(ShellFrames {
                session_id: session_id.clone(),
            }) as Arc<dyn FrameSource>
        }),
    })
}

/// The shell's mirror, reached over the same one socket everything else uses.
///
/// It holds a session id and nothing else. There is no cached frame, no
/// generation of its own and no damage queue here, and the absences are the
/// design: `04 §1.3` forbids a skin from holding a second opinion about the
/// plane's state, and a cached screenshot is exactly that. Every call goes to
/// the shell, which owns the mirror, the coverage and the geometry counter.
struct ShellFrames {
    session_id: String,
}

impl FrameSource for ShellFrames {
    fn frame(
        &self,
        region: Option<Rect>,
        scale: Option<f32>,
        _at: Timestamp,
    ) -> Result<Frame, PerceptionUnavailable> {
        let mut params = serde_json::json!({ "sessionId": self.session_id });
        match (region, scale) {
            // Rung 3 is a rectangle at native resolution, scale 1.0, with no
            // rounding to argue about. A caller asking for a scaled region is
            // refused rather than served one: `00 R43` (WA-11) says never send
            // an image the provider will resize, and a region we scaled
            // ourselves and a region a provider scaled are indistinguishable
            // once the factor is lost.
            (Some(_), Some(s)) if (s - 1.0).abs() > f32::EPSILON => {
                return Err(PerceptionUnavailable(format!(
                    "a region read is native resolution and this one asked for scale {s}; ask for the region at 1.0 and downscale nothing, or ask for the whole frame at a long edge"
                )));
            }
            (Some(rect), _) => {
                params["kind"] = serde_json::json!("region");
                params["rect"] = serde_json::json!({
                    "x": rect.x, "y": rect.y, "width": rect.width, "height": rect.height,
                });
            }
            (None, scale) => {
                params["kind"] = serde_json::json!("frame");
                if let Some(s) = scale {
                    // Relative to the framebuffer, which the shell knows and
                    // this side would have to keep a second copy of. Sent as
                    // a fraction of the long edge so the shell does the
                    // arithmetic against the size it is authoritative for.
                    params["scale"] = serde_json::json!(s);
                }
            }
        }
        let answer = call("screen.read", params).map_err(|e| PerceptionUnavailable(e.message))?;

        // "Nothing changed" is an answer and not a failure, and it has to stay
        // one through this layer: an agent that receives an error for it will
        // retry immediately rather than wait.
        if answer
            .get("unchanged")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            return Ok(Frame {
                bytes: crate::into_bytes(Vec::new()),
                covers: Rect::new(0, 0, 0, 0),
                generation: generation_of(answer.get("geometryGeneration")),
                complete: true,
            });
        }

        let observation = answer.get("observation").ok_or_else(|| {
            PerceptionUnavailable(
                "the plane answered screen.read with neither an observation nor `unchanged`, which is a plane older than this client".to_string(),
            )
        })?;
        // The WHOLE observation travels, base64 image included, because
        // `03 §9 A8` requires `space`, `scale`, `screens`, `primary_known`,
        // the geometry generation and `coverage` on every response at every
        // rung, and a response missing one is a bug rather than a compact
        // form. `00 R43` is the sharp half: the scale factor rides inside
        // `image.space` beside the pixels it belongs to, because a scale that
        // can be separated from its image will be.
        let described = serde_json::to_vec(observation)
            .map_err(|e| PerceptionUnavailable(format!("the frame could not be described: {e}")))?;
        let covers = observation
            .get("image")
            .and_then(|i| i.get("space"))
            .and_then(|s| s.get("region"))
            .map(rect_of)
            .unwrap_or_else(|| Rect::new(0, 0, 0, 0));
        Ok(Frame {
            bytes: crate::into_bytes(described),
            covers,
            generation: generation_of(observation.get("geometry_generation")),
            // `00 R6`. A partial frame names every rectangle it cannot vouch
            // for, and this is the boolean the plane above reads to know that.
            complete: observation
                .get("coverage")
                .and_then(serde_json::Value::as_str)
                == Some("complete"),
        })
    }

    fn damage(&self) -> Option<Damage> {
        let answer = call(
            "screen.damage",
            serde_json::json!({ "sessionId": self.session_id }),
        )
        .ok()?;
        // `00 R39b`. THE list, in the order the server sent them. The bounding
        // box comes beside it rather than instead of it: sizing a read from
        // the box would re-read a whole 4K frame to find two moved pixels.
        let rects: Vec<Rect> = answer
            .get("rects")
            .and_then(serde_json::Value::as_array)?
            .iter()
            .map(rect_of)
            .collect();
        if rects.is_empty() {
            // Not "the screen is still". A server whose damage tracking cannot
            // be trusted sends nothing either, which is why
            // `ClientCommand::SetAlwaysRefresh` exists.
            return None;
        }
        let bounds = answer.get("bounds").map(rect_of)?;
        Some(Damage {
            coverage: coverage_of(&rects, bounds),
            rects,
            bounds,
            generation: generation_of(answer.get("geometryGeneration")),
        })
    }
}

/// The share of the damage bounding box the rectangles actually touch.
///
/// Summed rather than unioned, because two rects in opposite corners union to
/// the whole screen and would report a coverage of one for four moved pixels.
/// Overlapping rects are double counted and the result is clamped, which
/// overstates rather than understates: a reader deciding whether a partial
/// read is worth it should be given the pessimistic number.
fn coverage_of(rects: &[Rect], bounds: Rect) -> f32 {
    let touched: u64 = rects
        .iter()
        .map(|r| u64::from(r.width) * u64::from(r.height))
        .sum();
    let area = u64::from(bounds.width) * u64::from(bounds.height);
    if touched == 0 || area == 0 {
        return 0.0;
    }
    (touched as f32 / area as f32).min(1.0)
}

fn rect_of(value: &serde_json::Value) -> Rect {
    let field = |name: &str| {
        value
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            .min(u64::from(u16::MAX)) as u16
    };
    Rect::new(field("x"), field("y"), field("width"), field("height"))
}

/// How far this client will count to reach a generation the shell named.
///
/// A session that has resized a million times is not a real situation, and the
/// cap is what stops a plane that answered with four billion from making this
/// process count to it. Anything above it is clamped, which turns an absurd
/// generation into a stale one: every value above the plane's current
/// generation is equally not current, and the comparison is for equality.
const MAX_GENERATION: u64 = 1_000_000;

/// A geometry generation the shell sent.
///
/// `GeometryGeneration` has no constructor from a `u32`, deliberately: the
/// counter is minted by the fence that owns it, and a public constructor would
/// let a client invent one. Stepping up from `FIRST` is the only honest way to
/// name a value that arrived over a wire.
fn generation_of(value: Option<&serde_json::Value>) -> GeometryGeneration {
    let want = value
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1)
        .min(MAX_GENERATION) as u32;
    let mut generation = GeometryGeneration::FIRST;
    while generation.get() < want {
        let next = generation.next();
        if next == generation {
            break;
        }
        generation = next;
    }
    generation
}

/// Rebuild the machine key the shell computed.
fn machine_from(value: Option<&serde_json::Value>) -> Result<MachineKey, ToolError> {
    let value = value.ok_or_else(|| {
        ToolError::new(
            codes::BAD_REQUEST,
            "the plane's attach reply carried no machine key, so there is no identity to derive a connection id from. That is a plane older than this client, and 04 §2.7's answer is that the missing feature does not exist rather than that something is broken",
        )
    })?;
    match value.get("kind").and_then(serde_json::Value::as_str) {
        Some("profile") => Ok(MachineKey::profile(string(value, "id"))),
        Some("endpoint") => {
            let protocol = ProtocolKind::parse(&string(value, "protocol")).ok_or_else(|| {
                ToolError::new(
                    codes::WRONG_PROTOCOL,
                    "the plane named a protocol this build does not know",
                )
            })?;
            Ok(MachineKey::endpoint(
                protocol,
                // ALREADY normalised, by the shell, which is the side that
                // owns `vnc_store::normalize_address`. Applying a second,
                // private copy of that rule here is exactly how the plane's
                // idea of "the same machine" and the window de-duplication's
                // idea of it would drift apart.
                string(value, "address"),
                value
                    .get("port")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as u16,
            ))
        }
        other => Err(ToolError::new(
            codes::BAD_REQUEST,
            format!(
                "the plane named a machine key of kind {other:?}, which this build cannot rebuild"
            ),
        )),
    }
}

/// Drain one limb's command channel onto the socket, for the life of the limb.
///
/// A plain OS thread and `blocking_recv`, not a tokio task, and the reason is
/// the trait: [`SessionSource::open`] is synchronous and may be called with no
/// runtime in scope, so a `tokio::spawn` here would panic in exactly the
/// configuration a test uses. The thread ends when the plane drops the sender,
/// which is what `Plane::close` does.
fn relay(
    session_id: String,
    mut receiver: tokio::sync::mpsc::Receiver<ClientCommand>,
    ledger: Arc<RelayLedger>,
) {
    std::thread::spawn(move || {
        // Marks the ledger closed however this thread ends, so a settle
        // waiting on it returns at once rather than waiting out its patience.
        struct Closing(Arc<RelayLedger>);
        impl Drop for Closing {
            fn drop(&mut self) {
                self.0.close();
            }
        }
        let _closing = Closing(Arc::clone(&ledger));
        // The last intent name reported, so a drag of two hundred pointer
        // events is one line in a pane and not two hundred. `00 R24` is about
        // never dropping something silently, and this drops nothing: what is
        // coalesced is the NOTICE, and the commands themselves all go.
        let mut reported: Option<&'static str> = None;
        loop {
            // Nothing queued: whatever was reported as in flight has gone out,
            // so the pane is told before this thread waits for the next
            // command. Without it the last command's name stayed "in flight"
            // in the person's pane after it had long been carried, because a
            // report was only ever sent when a NEW kind of command started; a
            // `dvv clip get` that sends one clipboard request and nothing else
            // showed as in flight until the lease timed out.
            let command = match receiver.try_recv() {
                Ok(command) => command,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => break,
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                    if reported.take().is_some() {
                        report_inflight(&session_id, &[]);
                    }
                    match receiver.blocking_recv() {
                        Some(command) => command,
                        None => break,
                    }
                }
            };
            ledger.took();
            let _finished = Finished(&ledger);
            // `00 R28`. An intent the driver serves natively is the one thing
            // on this channel with somebody blocked on the far end of it, so it
            // takes a method of its own and its ANSWER is the reply. Handled
            // before `encode_command` rather than inside it, because that
            // function's contract is one command onto a wire and this is a
            // request that waits.
            if let ClientCommand::Agent(intent) = command {
                serve_intent(&session_id, &intent);
                continue;
            }
            let name = command_kind(&command);
            let encoded = match encode_command(&command) {
                Some(encoded) => encoded,
                None => {
                    // Refused rather than dropped. A command this surface does
                    // not carry has to reach somebody as a sentence, because a
                    // command that ends silently makes an agent wait instead
                    // of retrying (`00 R7`).
                    tracing::warn!(
                        session = %session_id,
                        "dvvp.v1 does not carry {name}, so it was not sent"
                    );
                    continue;
                }
            };
            if reported != Some(name) {
                reported = Some(name);
                report_inflight(&session_id, &[name]);
            }
            let press = matches!(command, ClientCommand::Key { down: true, .. });
            if press && ledger.tripped() {
                // An earlier press in this action was refused. Sending the
                // ones after it would type the end of a word without its
                // middle, so they are held back and counted, and what went is
                // a clean prefix the settlement can name exactly. Releases and
                // everything else still go: a refused release strands a key.
                ledger.press_held_back();
                continue;
            }
            if let Err(error) = send_command(&session_id, &encoded) {
                tracing::warn!(session = %session_id, "{name} was refused: {}", error.message);
                ledger.refused(&error, press);
                if error.code == codes::LIMB_GONE {
                    // Nothing further of this attachment's will be accepted,
                    // so the thread stops rather than spinning a refusal per
                    // command for the rest of the session.
                    //
                    // Not on LEASE_REVOKED or LEASE_NOT_HELD any more. Both
                    // end: a person stops using the machine, or the person
                    // at a Boundary computer allows the tools again. A relay
                    // that stopped on them left the limb unable to carry
                    // anything for the rest of the process, which is how one
                    // click on a pane stopped an agent for good.
                    return;
                }
            }
        }
    });
}

/// Tell the application what this limb's relay is carrying right now, for the
/// person's pane. An empty list says it has carried everything it was given.
fn report_inflight(session_id: &str, inflight: &[&str]) {
    let _ = call(
        "control.report",
        serde_json::json!({
            "sessionId": session_id,
            "held": true,
            "phase": "held",
            "holderKind": "agent",
            "holderLabel": "dvv",
            "humanTookOver": false,
            "inflight": inflight,
        }),
    );
}

/// Counts one command as carried when it goes out of scope, so every path
/// through the relay loop, `continue` and `return` included, finishes what it
/// took.
struct Finished<'a>(&'a RelayLedger);

impl Drop for Finished<'_> {
    fn drop(&mut self) {
        self.0.finished();
    }
}

/// How long the relay keeps offering one command to a session whose queue is
/// full before it gives up and reports it.
///
/// `limb.command` answers `BACKPRESSURE` when the session's own channel is
/// full, which on a slow server is a matter of milliseconds, not a fault.
/// Dropping the command there was how typed text lost characters with nobody
/// told. Two seconds is far longer than any real burst takes to drain, and a
/// session still full after that is stuck rather than busy.
const RELAY_BACKPRESSURE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);

/// How long a settle waits for the relay to carry what is already queued.
///
/// One command is one socket round trip, well under a millisecond on the same
/// machine, so this is only ever reached when the application has stopped
/// answering. Generous, because what it bounds is a report and not an action.
const RELAY_SETTLE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(15);

/// Put one encoded command on the session, waiting out a full queue.
fn send_command(session_id: &str, encoded: &serde_json::Value) -> Result<(), ToolError> {
    let started = std::time::Instant::now();
    let mut pause = std::time::Duration::from_millis(2);
    loop {
        match call(
            "limb.command",
            serde_json::json!({ "sessionId": session_id, "command": encoded }),
        ) {
            Err(error)
                if error.code == "BACKPRESSURE"
                    && started.elapsed() < RELAY_BACKPRESSURE_PATIENCE =>
            {
                std::thread::sleep(pause);
                pause = (pause * 2).min(std::time::Duration::from_millis(50));
            }
            other => return other.map(|_| ()),
        }
    }
}

/// One relay's account of what it has carried and what was refused.
///
/// The relay is fire and forget from the plane's side: `agent-plane` puts a
/// command on a channel and counts it delivered. The ledger is how the plane
/// finds out what the application actually did with it, so a settlement that
/// says delivered means the far side took every keystroke.
#[derive(Default)]
pub(crate) struct RelayLedger {
    state: Mutex<LedgerState>,
    moved: std::sync::Condvar,
    /// The sending half of the relay's channel, held weakly so the ledger does
    /// not keep the relay alive. Read for whether anything is still queued.
    queue: Mutex<Option<tokio::sync::mpsc::WeakSender<ClientCommand>>>,
}

#[derive(Default)]
struct LedgerState {
    taken: u64,
    finished: u64,
    closed: bool,
    /// The first refusal since the last settle, as a code and a sentence.
    refused: Option<(String, String)>,
    presses_refused: u32,
    /// A key press was refused since the last settle, so later presses are
    /// held back.
    tripped: bool,
}

impl RelayLedger {
    fn watching(sender: &tokio::sync::mpsc::Sender<ClientCommand>) -> Arc<RelayLedger> {
        let ledger = RelayLedger::default();
        *lock(&ledger.queue) = Some(sender.downgrade());
        Arc::new(ledger)
    }

    fn took(&self) {
        lock(&self.state).taken += 1;
    }

    fn finished(&self) {
        lock(&self.state).finished += 1;
        self.moved.notify_all();
    }

    fn close(&self) {
        lock(&self.state).closed = true;
        self.moved.notify_all();
    }

    fn tripped(&self) -> bool {
        lock(&self.state).tripped
    }

    fn press_held_back(&self) {
        let mut state = lock(&self.state);
        state.presses_refused = state.presses_refused.saturating_add(1);
    }

    fn refused(&self, error: &ToolError, press: bool) {
        let mut state = lock(&self.state);
        if state.refused.is_none() {
            state.refused = Some((error.code.clone(), error.message.clone()));
        }
        if press {
            state.tripped = true;
            state.presses_refused = state.presses_refused.saturating_add(1);
        }
    }

    fn is_closed(&self) -> bool {
        lock(&self.state).closed
    }

    /// Nothing queued and nothing in hand.
    fn idle(&self, state: &LedgerState) -> bool {
        let queued = lock(&self.queue)
            .as_ref()
            .and_then(tokio::sync::mpsc::WeakSender::upgrade)
            .is_some_and(|sender| sender.capacity() < sender.max_capacity());
        !queued && state.taken == state.finished
    }

    /// Wait for the relay to carry everything queued, then hand back and clear
    /// what was refused.
    ///
    /// Idle has to be seen twice a couple of milliseconds apart. A command the
    /// relay has just received has left the queue a moment before `took`
    /// counts it, and one look could fall in that gap. The plane pauses after
    /// every typed character for longer than that anyway.
    fn settle(&self, patience: std::time::Duration) -> Option<InputRefused> {
        let deadline = std::time::Instant::now() + patience;
        let mut idle_once = false;
        let mut state = lock(&self.state);
        loop {
            if state.closed {
                break;
            }
            if self.idle(&state) {
                if idle_once {
                    break;
                }
                idle_once = true;
            } else {
                idle_once = false;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                tracing::warn!(
                    "the relay was still carrying commands after {} s; reporting what it has refused so far",
                    patience.as_secs()
                );
                break;
            }
            let wait = (deadline - now).min(std::time::Duration::from_millis(2));
            state = self
                .moved
                .wait_timeout(state, wait)
                .map(|(guard, _)| guard)
                .unwrap_or_else(|e| e.into_inner().0);
        }
        let refused = state.refused.take();
        let presses_refused = std::mem::take(&mut state.presses_refused);
        state.tripped = false;
        refused.map(|(code, why)| InputRefused {
            code,
            why,
            presses_refused,
        })
    }
}

/// Every relay's ledger, by session id.
/// What each Boundary session's computer lets this helper do with its
/// clipboard, by session ID, as the shell last reported it on an attach or a
/// status read. A session missing here offers no clipboard: its computer
/// never said, which is every DeskVNC Support older than clipboard over
/// Boundary.
fn boundary_clipboards() -> &'static Mutex<BTreeMap<String, BoundaryClipboard>> {
    static CLIPBOARDS: std::sync::OnceLock<Mutex<BTreeMap<String, BoundaryClipboard>>> =
        std::sync::OnceLock::new();
    CLIPBOARDS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// A Boundary computer's clipboard rights for this helper.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct BoundaryClipboard {
    /// Text set here is put on that computer's clipboard.
    write: bool,
    /// What the person there copies comes here.
    read: bool,
}

/// Which Boundary sessions the person there lets this helper only watch, by
/// session ID, as the shell last reported it on an attach or a status read.
/// A session missing here is controllable, or its computer has not said yet,
/// or the DeskVNCViewer is older than this dvv and never says.
fn boundary_view_only() -> &'static Mutex<std::collections::BTreeSet<String>> {
    static VIEW_ONLY: std::sync::OnceLock<Mutex<std::collections::BTreeSet<String>>> =
        std::sync::OnceLock::new();
    VIEW_ONLY.get_or_init(|| Mutex::new(std::collections::BTreeSet::new()))
}

/// Keep what a shell record (`limb.attach`, `limb.status`) says about what
/// the session's computer allows: control, and the clipboard rights. A
/// record without clipboard rights, from a computer that never said or a
/// DeskVNCViewer older than this dvv, takes them away. One that says
/// `"control": false` takes control away until a later record says
/// otherwise; one without the field leaves control offered, as it was
/// before the shell said.
fn note_rights(session_id: &str, record: &serde_json::Value) {
    let rights = record.get("clipboard").and_then(|c| {
        Some(BoundaryClipboard {
            write: c.get("write")?.as_bool()?,
            read: c.get("read")?.as_bool()?,
        })
    });
    let mut held = lock(boundary_clipboards());
    match rights {
        Some(rights) => held.insert(session_id.to_string(), rights),
        None => held.remove(session_id),
    };
    drop(held);
    let mut watching = lock(boundary_view_only());
    if record.get("control").and_then(serde_json::Value::as_bool) == Some(false) {
        watching.insert(session_id.to_string());
    } else {
        watching.remove(session_id);
    }
}

fn ledgers() -> &'static Mutex<BTreeMap<String, Arc<RelayLedger>>> {
    static LEDGERS: std::sync::OnceLock<Mutex<BTreeMap<String, Arc<RelayLedger>>>> =
        std::sync::OnceLock::new();
    LEDGERS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Carry one native intent over the socket, and hand the answer back to the
/// dispatch that is blocked on it.
///
/// `00 R51b` closing on this side. The shell's `limb.exec` is synchronous:
/// it puts the intent on the session's wire, waits for the driver's
/// `AgentServed` or `AgentRefused`, and answers with it. So this thread blocks
/// for as long as the command runs, which is what the relay thread is for.
///
/// **Every path ends in an answer.** A refusal, a decode failure and a socket
/// failure all reach `note_refused`, because the alternative is a dispatch that
/// waits out its whole deadline for an answer that already exists, which is
/// exactly the failure `00 R28` is about.
fn serve_intent(session_id: &str, intent: &limb_core::intent::AgentIntent) {
    let Some(limb) = lock(answerable()).get(session_id).cloned() else {
        // Nothing to answer to. The plane registers the attachment before any
        // intent can be submitted against it, so this is unreachable rather
        // than a case; it is logged rather than ignored because if it ever
        // happens it is an intent that will time out for a reason nobody wrote
        // down.
        tracing::warn!(
            session = %session_id,
            "an intent reached the relay for a session no attachment is registered against"
        );
        return;
    };
    let Some(params) = exec_params(session_id, intent) else {
        limb.note_refused(intent.refuse(format!(
            "dvvp.v1 carries `exec` natively and nothing else: {} is refused here rather than sent, because an intent that arrives somewhere nothing answers it makes an agent wait instead of retrying (00 R7)",
            intent.kind.name()
        )));
        return;
    };
    match call("limb.exec", params) {
        Ok(answer) => match run_from(&answer) {
            Ok(run) => {
                limb.note_served(intent.serve(remote_core::intent::ServedAnswer::Ran(run)));
            }
            // The far side answered something this build cannot describe,
            // which is a plane newer than this client (`04 §2.7`). Its own
            // words go in the refusal rather than being replaced by ours, so
            // whatever it did say still reaches the agent.
            Err(why) => {
                limb.note_refused(intent.refuse(format!(
                    "DeskVNCViewer answered that command in a shape this build of dvv cannot read, so nothing is reported rather than a guessed exit status (05 §3): {why}"
                )));
            }
        },
        Err(refused) => {
            limb.note_refused(intent.refuse(refused.message));
        }
    }
}

/// One `exec` intent, as `limb.exec`'s parameters.
///
/// `None` for every other intent, and the caller turns that into a refusal.
/// There is no arm here for `pty_run` or `declare`: `ssh-core` refuses both
/// with reasons of its own, and a second, weaker copy of that refusal here
/// would be a place for the two to disagree.
fn exec_params(
    session_id: &str,
    intent: &limb_core::intent::AgentIntent,
) -> Option<serde_json::Value> {
    use base64::Engine as _;
    let limb_core::intent::IntentKind::Exec { spec } = &intent.kind else {
        return None;
    };
    let mut params = serde_json::json!({
        "sessionId": session_id,
        "command": spec.command,
        // Milliseconds, and required on the far side too. `05 §4.1` gives this
        // no default anywhere it appears, and the reason travels with it: a
        // command with no timeout on a machine an agent cannot see is a hang
        // nobody notices.
        "timeoutMs": spec.timeout.as_millis().min(u128::from(u64::MAX)) as u64,
        "env": spec.env.iter().map(|(k, v)| serde_json::json!([k, v])).collect::<Vec<_>>(),
    });
    if let Some(cwd) = &spec.cwd {
        params["cwd"] = serde_json::json!(cwd);
    }
    if let Some(cap) = spec.max_output_bytes {
        params["maxOutputBytes"] = serde_json::json!(cap);
    }
    if let Some(stdin) = &spec.stdin {
        params["stdinBase64"] =
            serde_json::json!(base64::engine::general_purpose::STANDARD.encode(stdin));
    }
    Some(params)
}

/// The shell's answer to a `limb.exec`, as [`remote_core::intent::CommandRun`].
///
/// **Nothing here invents a status** (`00 R7`, `05 §3`). An absent code stays
/// absent, a signal is never coerced into `128 + signum`, and a tier name this
/// build does not know is an error rather than the nearest tier: `exec` is the
/// far side's own `exit-status` off the wire and a sentinel is a number scraped
/// from a prompt, and a caller told the second was the first would trust a
/// number it should have questioned.
///
/// # Errors
///
/// A sentence naming what could not be read, which the caller turns into a
/// refusal carrying it.
fn run_from(answer: &serde_json::Value) -> Result<remote_core::intent::CommandRun, String> {
    use base64::Engine as _;
    use remote_core::intent::{CommandExit, CommandRun, Dropped, ExitTier, Truncation, Unanswered};

    let status = answer
        .get("status")
        .ok_or("the answer carried no `status`, and an exit status is one of the five things 05 §4.1 requires of one")?;
    let source = match status.get("source").and_then(serde_json::Value::as_str) {
        Some("exec") => ExitTier::Exec,
        Some("osc133") => ExitTier::Osc133,
        Some("sentinel") => ExitTier::Sentinel,
        Some("helper") => ExitTier::Helper,
        other => {
            return Err(format!(
                "`status.source` was {other:?}, which is a provenance this build does not know. It is refused rather than mapped onto the nearest tier, because the tiers are not equivalent"
            ));
        }
    };
    let unanswered = match status.get("unanswered").and_then(serde_json::Value::as_str) {
        None => None,
        Some("deadline") => Some(Unanswered::Deadline),
        Some("link-lost") => Some(Unanswered::LinkLost),
        Some("tier") => Some(Unanswered::Tier),
        Some(other) => {
            return Err(format!(
                "`status.unanswered` was {other:?}, which is a reason this build does not know"
            ));
        }
    };
    let code = match status.get("code") {
        Some(serde_json::Value::Null) | None => None,
        Some(value) => Some(
            value
                .as_i64()
                .and_then(|c| i32::try_from(c).ok())
                .ok_or("`status.code` is not an exit code")?,
        ),
    };
    let signal = status
        .get("signal")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    // `crate::into_bytes` rather than a `bytes` dependency line, which is the
    // trick that function exists for and explains: this crate's manifest is
    // deliberately small and the type is inferred off the field it lands in.
    let decode = |field: &str| -> Result<_, String> {
        let text = answer
            .get(field)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .map(crate::into_bytes)
            .map_err(|e| format!("`{field}` is not base64: {e}"))
    };
    let dropped = answer.get("dropped");
    let stream = |field: &str| -> Dropped {
        let value = dropped.and_then(|d| d.get(field));
        Dropped {
            bytes: value
                .and_then(|v| v.get("bytes"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
            lines: value
                .and_then(|v| v.get("lines"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        }
    };
    Ok(CommandRun {
        status: CommandExit {
            code,
            signal,
            source,
            unanswered,
        },
        stdout: decode("stdoutBase64")?,
        stderr: decode("stderrBase64")?,
        dropped: Truncation {
            cap: dropped
                .and_then(|d| d.get("cap"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
            stdout: stream("stdout"),
            stderr: stream("stderr"),
        },
        duration: std::time::Duration::from_millis(
            answer
                .get("durationMs")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        ),
    })
}

/// How long the plane should wait for a driver's answer to this intent.
///
/// `None` for everything the plane lowers, where the plane's own default is
/// the right number and this crate has no better one. `Some` for the two that
/// carry a command, because their answer cannot arrive before the command has
/// finished and the command's own timeout is a number the CALLER chose.
///
/// The slack covers the socket round trip and the driver's wind down. It is
/// deliberately larger than the shell's own slack on the same command, so that
/// the shell's timeout report is what reaches the agent rather than this side
/// giving up first and reporting a timeout of its own for the same wait.
fn answer_window(kind: &IntentKind) -> Option<std::time::Duration> {
    match kind {
        IntentKind::Exec { spec } | IntentKind::PtyRun { spec } => Some(
            spec.timeout
                .saturating_add(std::time::Duration::from_secs(10)),
        ),
        _ => None,
    }
}

/// One [`ClientCommand`], as the wire spells it.
///
/// An exhaustive match with NO wildcard, deliberately. `ClientCommand` does
/// not derive `Serialize` precisely so that a new variant is a compile error
/// where somebody has to decide what happens to it
/// (`crates/remote-core/src/commands.rs`), and putting a `_ =>` here would
/// throw that away at the one boundary where it matters most.
///
/// `None` means "this surface does not carry that", which the caller reports
/// rather than swallows.
fn encode_command(command: &ClientCommand) -> Option<serde_json::Value> {
    use serde_json::json;
    Some(match command {
        ClientCommand::Pointer { x, y, button_mask } => {
            json!({ "kind": "pointer", "x": x, "y": y, "buttonMask": button_mask })
        }
        ClientCommand::Key {
            keysym,
            keycode,
            down,
        } => json!({ "kind": "key", "keysym": keysym, "keycode": keycode, "down": down }),
        ClientCommand::ReleaseAllKeys => json!({ "kind": "release-all-keys" }),
        ClientCommand::ClipboardText(text) => json!({ "kind": "clipboard-text", "text": text }),
        ClientCommand::ClipboardRequest { formats } => {
            json!({ "kind": "clipboard-request", "formats": formats })
        }
        ClientCommand::SetQuality(preset) => {
            json!({ "kind": "set-quality", "preset": quality_name(*preset) })
        }
        ClientCommand::RequestResize { width, height } => {
            json!({ "kind": "request-resize", "width": width, "height": height })
        }
        ClientCommand::Refresh => json!({ "kind": "refresh" }),
        ClientCommand::SetAlwaysRefresh(on) => json!({ "kind": "set-always-refresh", "on": on }),
        ClientCommand::SetViewOnly(on) => json!({ "kind": "set-view-only", "on": on }),
        ClientCommand::SetPreferScancodes(on) => {
            json!({ "kind": "set-prefer-scancodes", "on": on })
        }
        ClientCommand::TerminalInput(bytes) => {
            json!({ "kind": "terminal-input", "bytes": bytes.to_vec() })
        }
        ClientCommand::ResizeTerminal { cols, rows } => {
            json!({ "kind": "resize-terminal", "cols": cols, "rows": rows })
        }
        // The four a person owns and an agent must never send (D7), plus the
        // two that are the shell's own lifecycle rather than an intent. None
        // of them is reachable from the lowering, and none of them gets an arm
        // that could later be filled in by accident.
        ClientCommand::ProvideCredentials { .. }
        | ClientCommand::CancelCredentials
        | ClientCommand::ChooseMacSession { .. }
        | ClientCommand::TrustCertificate { .. }
        | ClientCommand::ReconnectNow
        | ClientCommand::Disconnect => return None,
        // `00 R28`: an agent intent the driver serves natively. It does not go
        // on `limb.command` at all, because that method answers "delivered"
        // and an intent's answer is the whole point of sending it. [`relay`]
        // takes this variant before it reaches here and calls
        // [`serve_intent`], so this arm is unreachable and is written anyway,
        // because the day somebody encodes a command from somewhere else this
        // is the arm that stops an intent going out with nothing listening.
        ClientCommand::Agent(_) => return None,
    })
}

fn quality_name(preset: remote_core::options::QualityPreset) -> &'static str {
    use remote_core::options::QualityPreset;
    match preset {
        QualityPreset::Auto => "auto",
        QualityPreset::High => "high",
        QualityPreset::Medium => "medium",
        QualityPreset::Low => "low",
        QualityPreset::BlackAndWhite => "bw",
    }
}

/// One word for a command, for a log line and for the in flight notice.
fn command_kind(command: &ClientCommand) -> &'static str {
    match command {
        ClientCommand::Pointer { .. } => "pointer",
        ClientCommand::Key { .. } => "key",
        ClientCommand::ReleaseAllKeys => "release-all-keys",
        ClientCommand::ClipboardText(_) => "clipboard-text",
        ClientCommand::ClipboardRequest { .. } => "clipboard-request",
        ClientCommand::TerminalInput(_) => "terminal-input",
        ClientCommand::ResizeTerminal { .. } => "resize-terminal",
        _ => "settings",
    }
}

/// A limb the application owns, described from this side of the socket.
///
/// Everything on [`limb_core::limb::Limb`]'s card is `&'static str`, which is
/// the right shape for a limb author and the wrong shape for a description
/// that arrived over a wire. So the card is chosen by protocol here rather
/// than carried on the socket, and the socket carries only what genuinely
/// varies per session: the state, the size and the machine.
struct RemoteLimb {
    kind: ProtocolKind,
    grounding: Grounding,
    /// Whether the shell attached a framebuffer mirror to this session.
    ///
    /// Carried on the limb rather than only on the observatory because the
    /// CARD has to agree with it: a card that offers `capture` on a limb with
    /// no mirror is a card promising a screenshot every call refuses, and an
    /// agent reads the card before it reads a refusal.
    has_mirror: bool,
    /// The shell's session this limb is a handle to. A Boundary limb looks
    /// its clipboard rights up by it, because they change while the limb
    /// lives.
    session_id: String,
}

impl RemoteLimb {
    fn new(kind: ProtocolKind, has_mirror: bool) -> RemoteLimb {
        RemoteLimb {
            kind,
            grounding: match kind {
                ProtocolKind::Ssh => Grounding::Cells,
                _ => Grounding::Pixels,
            },
            has_mirror,
            session_id: String::new(),
        }
    }

    fn for_session(mut self, session_id: &str) -> RemoteLimb {
        self.session_id = session_id.to_string();
        self
    }

    /// What this Boundary limb's computer lets it do with its clipboard now.
    fn boundary_clipboard(&self) -> BoundaryClipboard {
        lock(boundary_clipboards())
            .get(&self.session_id)
            .copied()
            .unwrap_or_default()
    }

    /// Whether the person at this Boundary limb's computer lets it control
    /// the computer now, rather than only watch.
    fn boundary_control(&self) -> bool {
        !lock(boundary_view_only()).contains(&self.session_id)
    }
}

/// Said when the person at a Boundary computer lets the helper only watch.
const BOUNDARY_VIEW_ONLY: &str = "the person at that Boundary computer lets this helper watch only, so nothing typed, clicked or scrolled would reach it. Ask them to give control in DeskVNC Support";

/// A Boundary desktop's card. Control appears only while the person there
/// lets the helper control the computer, and clipboard read and write each
/// only while the computer says so. All three come and go during the session.
fn boundary_capabilities(
    mirror: bool,
    control: bool,
    clip: BoundaryClipboard,
) -> &'static [Capability] {
    use Capability::*;
    static CARDS: std::sync::OnceLock<Vec<Vec<Capability>>> = std::sync::OnceLock::new();
    let index = |mirror: bool, control: bool, write: bool, read: bool| {
        usize::from(mirror) << 3
            | usize::from(control) << 2
            | usize::from(write) << 1
            | usize::from(read)
    };
    let cards = CARDS.get_or_init(|| {
        let mut cards = vec![Vec::new(); 16];
        for bits in 0..16usize {
            let (mirror, control, write, read) =
                (bits & 8 != 0, bits & 4 != 0, bits & 2 != 0, bits & 1 != 0);
            let card = &mut cards[index(mirror, control, write, read)];
            card.push(View);
            if mirror {
                card.push(Capture);
            }
            if control {
                card.push(Control);
            }
            card.extend([Close, HostsRead]);
            if read {
                card.push(ClipboardRead);
            }
            if write {
                card.push(ClipboardWrite);
            }
            card.push(Exec);
        }
        cards
    });
    &cards[index(mirror, control, clip.write, clip.read)]
}

impl remote_core::driver::ProtocolDriver for RemoteLimb {
    fn kind(&self) -> ProtocolKind {
        self.kind
    }

    /// Nothing here spawns a session, and that is the honest answer rather
    /// than a gap: the session already exists, inside the application, and
    /// this limb is a handle to it. Implemented rather than left as a panic
    /// because `Limb` is a supertrait of `ProtocolDriver` and a panic in a
    /// required method is a landmine for the first caller who reaches it.
    fn spawn(
        &self,
        _id: String,
        _options: remote_core::options::ConnectOptions,
        _events: tokio::sync::mpsc::Sender<remote_core::events::SessionEvent>,
    ) -> Result<remote_core::driver::SessionHandle, remote_core::driver::OptionsMismatch> {
        Err(remote_core::driver::OptionsMismatch {
            expected: self.kind,
            actual: self.kind,
        })
    }
}

impl limb_core::limb::Limb for RemoteLimb {
    fn describe(&self) -> limb_core::limb::LimbDescription {
        use limb_core::limb::{LimbDescription, Preference};
        match self.grounding {
            Grounding::Cells => LimbDescription {
                what: "A login shell on a PTY, on a machine DeskVNCViewer has open.",
                coordinates: "Character cells, columns and rows.",
                settling: "Settled means no output for the quiet window, which is exact about the wire and silent about whether the far side is thinking.",
                preference: Preference::Preferred,
                preference_reason: "Text is the one modality where an agent is not guessing.",
                steer_away: None,
            },
            _ if self.has_mirror => LimbDescription {
                what: "A remote desktop, on a machine DeskVNCViewer has open.",
                coordinates: "Framebuffer pixels, one space for the whole desktop, origin top left.",
                settling: "Settled means the server has reported no damage for the quiet window, which is exact about what the server said and silent about whether the far side is still working.",
                preference: Preference::Fallback,
                preference_reason: "Pixels cost more than text and say less: read a machine over SSH where it answers there, and act here.",
                steer_away: Some(
                    "If this machine also answers over SSH, read there and act here. Reading changed regions is far cheaper than a full frame: after an action call dvv_screen with form \"damage-crop\", which returns only the changed regions, not a whole desktop.",
                ),
            },
            _ => LimbDescription {
                what: "A remote desktop, on a machine DeskVNCViewer has open.",
                coordinates: "Framebuffer pixels, one space for the whole desktop, origin top left.",
                settling: "Settled cannot be answered on this connection: it was opened without a framebuffer mirror, so there is no damage here to wait on.",
                preference: Preference::Fallback,
                preference_reason: "Pixels cost more than text and say less, and on this connection they were not paid for.",
                steer_away: Some(
                    "This connection was opened without perception, so it can be typed at and clicked and not looked at. Open it again with perceive set, or read the machine over SSH if it answers there.",
                ),
            },
        }
    }

    /// What this limb can EVER offer, before the grant is intersected with it.
    ///
    /// `Capture` appears only on a limb the shell actually attached a mirror
    /// to, and its absence everywhere else is the design: a card that offered
    /// it with no mirror behind it would be a card promising a screenshot that
    /// every call refuses.
    ///
    /// `Exec` appears on a TERMINAL limb and nowhere else, for the same reason
    /// read the other way. `ssh-core` opens a second channel per RFC 4254 §6.5
    /// and reads the far side's own `exit-status` per §6.10, so a shell limb
    /// can genuinely offer it; nothing behind a framebuffer can, and offering
    /// it there would be a card promising a command that every call refuses.
    /// Being on the card is not being granted it: `exec` is in no role bundle
    /// (`00 R19`), so it is still only reachable by a grant naming the string.
    ///
    /// A Boundary desktop is the one framebuffer that does offer it. Its
    /// session carries a command stream beside the screen, and the person at
    /// that computer has to allow it before an agent can attach at all.
    ///
    /// A Boundary desktop offers its clipboard only as its computer allows:
    /// `clipboard.write` while the helper has control there, and
    /// `clipboard.read` while the person lets the helper see what they copy.
    /// A computer too old to carry a clipboard never says, and offers neither.
    fn capabilities(&self) -> &'static [Capability] {
        match self.grounding {
            Grounding::Pixels if self.kind == ProtocolKind::Boundary => boundary_capabilities(
                self.has_mirror,
                self.boundary_control(),
                self.boundary_clipboard(),
            ),
            Grounding::Cells => &[
                Capability::View,
                Capability::Control,
                Capability::Close,
                Capability::HostsRead,
                Capability::TerminalRead,
                Capability::TerminalWrite,
                Capability::Exec,
            ],
            _ if self.has_mirror => &[
                Capability::View,
                Capability::Capture,
                Capability::Control,
                Capability::Close,
                Capability::HostsRead,
                Capability::ClipboardRead,
                Capability::ClipboardWrite,
            ],
            _ => &[
                Capability::View,
                Capability::Control,
                Capability::Close,
                Capability::HostsRead,
                Capability::ClipboardRead,
                Capability::ClipboardWrite,
            ],
        }
    }

    fn supports(&self, intent: limb_core::intent::IntentName) -> limb_core::limb::Support {
        use limb_core::intent::IntentName::*;
        use limb_core::limb::Support;
        let watching = self.kind == ProtocolKind::Boundary && !self.boundary_control();
        match intent {
            Type | Press | Move | Click | Drag | Scroll if watching => Support::Unsupported {
                because: BOUNDARY_VIEW_ONLY,
            },
            Type | Press | Tune => Support::Lowered,
            ClipboardGet | ClipboardSet => match self.grounding {
                Grounding::Cells => Support::Unsupported {
                    because: "a PTY has no clipboard of its own; paste into it with send bytes instead",
                },
                _ if self.kind == ProtocolKind::Boundary => {
                    let clip = self.boundary_clipboard();
                    match intent {
                        ClipboardSet if clip.write => Support::Lowered,
                        ClipboardGet if clip.read => Support::Lowered,
                        ClipboardSet => Support::Unsupported {
                            because: "that Boundary computer takes clipboard text only while the helper has control, and only from a DeskVNC Support new enough to carry a clipboard. Type the text instead, or ask the person to give control",
                        },
                        _ => Support::Unsupported {
                            because: "the person at that Boundary computer has not let this helper see what they copy, or their DeskVNC Support is too old to carry a clipboard. They can tick Also let them see what I copy",
                        },
                    }
                }
                _ => Support::Lowered,
            },
            SendBytes => match self.grounding {
                Grounding::Cells => Support::Lowered,
                _ => Support::Unsupported {
                    because: "raw bytes are a terminal's input; on a desktop use type, which becomes key events the server's own keymap reads",
                },
            },
            Move | Click | Drag | Scroll => match self.grounding {
                Grounding::Pixels => Support::Lowered,
                _ => Support::Unsupported {
                    because: "a PTY has no pointer; type instead, or act on the desktop connection for the same machine",
                },
            },
            Wait | Cancel => Support::Observed,
            // A terminal has no framebuffer to mirror, so the desktop sentence
            // below ("open it again with perceive set") was advice that could
            // never work here.
            ReadScreen | Capture if matches!(self.grounding, Grounding::Cells) => {
                Support::Unsupported {
                    because: "this is a terminal connection: it has no framebuffer, and its output is drawn in DeskVNCViewer's window and not handed to agents in this build, so there is no screen or text here to read. Run the command with dvv_run instead, which returns the whole output with the far side's exit status. dvv_term_send still types into this terminal",
                }
            }
            ReadScreen | Capture if self.has_mirror => Support::Observed,
            ReadScreen | Capture => Support::Unsupported {
                because: "this connection was opened without a framebuffer mirror, so there are no pixels behind it to read. Open the machine again with perceive set, ask the user to look at the window, or read the machine over SSH if it answers there",
            },
            Scancode => Support::Unsupported {
                because: "this connection refuses raw scancodes outright, whatever the grant carries: a scancode types what the remote layout says that key is, and nothing anywhere reports the difference",
            },
            // `00 R51b`. A shell limb serves this itself: the intent goes to
            // `ssh-core` whole, which opens a second channel (RFC 4254 §6.5)
            // and reads the far side's own `exit-status` (§6.10), and the
            // answer comes back over `limb.exec` as the reply to the request
            // that sent it. On a desktop limb there is no such channel and no
            // honest way to invent one.
            //
            // A Boundary session is the exception among desktops: the support
            // app on that computer runs the command itself and answers with the
            // process's own exit status, over a stream beside the screen.
            Exec => match self.grounding {
                Grounding::Cells => Support::Native,
                _ if self.kind == ProtocolKind::Boundary => Support::Native,
                _ => Support::Unsupported {
                    because: "a framebuffer has no command channel: an exec needs a shell, so run it on the SSH connection for this machine. Typing a command into a terminal window on the desktop is not the same thing and has no exit status",
                },
            },
            // Both refused by `ssh-core` with reasons of its own, and named
            // here so an agent is told before it spends a round trip finding
            // out. A second, weaker copy of those reasons is not written here;
            // the driver's own sentence is what an agent sees if it asks.
            PtyRun => Support::Unsupported {
                because: "running a command on the PTY the person is watching is not served on this build: the exit status would have to be scraped from a prompt, and exec on the same machine answers with the far side's own status instead",
            },
            Declare => Support::Unsupported {
                because: "this build declares no working directory or environment between commands: a second SSH channel inherits nothing, so pass cwd and env with each exec (05 §3.3)",
            },
            // `IntentName` is `#[non_exhaustive]`. An intent added after this
            // build is refused with a sentence rather than accepted and
            // dropped, because an intent that ends silently makes an agent
            // wait rather than retry.
            _ => Support::Unsupported {
                because: "this connection was written before that intent existed",
            },
        }
    }

    fn perception(&self) -> limb_core::limb::PerceptionSet {
        limb_core::limb::PerceptionSet {
            // A claim about this SURFACE and not about the machine. The
            // framebuffer always exists; whether any of it is readable through
            // dvvp.v1 depends on whether a mirror was paid for at open time,
            // which is `04 §8` OQ-3's opt in per session: eight 4K sessions
            // would be 264 MB of mirror before anything is decoded.
            frames: self.has_mirror,
            cells: matches!(self.grounding, Grounding::Cells),
            // `00 R42`. There are no window fields on this surface and there
            // will not be inferred ones: an inferred tree that is not labelled
            // inferred is a fabrication.
            structure: false,
        }
    }

    fn grounding(&self) -> Grounding {
        self.grounding
    }

    fn quiescence(&self) -> limb_core::limb::QuiescencePolicy {
        use limb_core::limb::{Confidence, QuiescencePolicy, QuiescenceSignal};
        QuiescencePolicy {
            signal: match self.grounding {
                Grounding::Cells => QuiescenceSignal::OutputBytes,
                // `Damage` only where a mirror was paid for. The rectangles
                // reach this side by asking (`screen.damage`) rather than by
                // being pushed, which is the shape [`SessionSource`] is, and
                // a limb with no mirror has nothing to ask about: claiming to
                // watch damage there would be a wait that never settles and
                // never says why.
                _ if self.has_mirror => QuiescenceSignal::Damage,
                _ => QuiescenceSignal::None,
            },
            default_quiet: std::time::Duration::from_millis(750),
            confidence: Confidence::Inferred,
        }
    }

    fn limits(&self) -> limb_core::limb::LimbLimits {
        limb_core::limb::LimbLimits {
            max_in_flight: 1,
            pointer_per_sec: 60,
            keys_per_sec: 60,
            bytes_per_sec: 1_000_000,
            // The application decides which sessions exist, so there is no
            // ceiling to state here: a slot nobody has open is refused by the
            // plane, by name, with the count it does have.
            max_slots: None,
        }
    }

    fn degraded(&self, _stats: &limb_core::SessionStats) -> Option<limb_core::limb::Degraded> {
        None
    }
}

/// Which limb a tool is aimed at (`04 §4.1`).
///
/// The trio, adopted from BrowserGlass's `targetSelectorProperties()`
/// wholesale, and the reason is theirs: **an agent must never need a different
/// tool because its target happens to be in a group.**
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selector {
    pub limb_id: Option<String>,
    pub group_id: Option<String>,
    /// An index into the group, or a limb id. Required when `group_id` is
    /// given.
    pub member: Option<String>,
}

/// One limb, as `dvv_limbs` and `dvv_status` report it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LimbCard {
    pub limb_id: String,
    pub protocol: String,
    pub host: String,
    pub slot: u16,
    pub state: serde_json::Value,
    pub size: Size,
    /// `pixels` on a desktop limb, `cells` on a terminal one, `none` on a limb
    /// that can be typed at and not pointed at.
    pub grounding: &'static str,
    pub geometry_generation: u32,
    /// What this limb can EVER offer, before it is intersected with the grant.
    pub offers: Vec<String>,
    /// What this attachment may ACTUALLY do here: the intersection of the two.
    /// This is the whole of "capabilities per limb", and it is why nothing in
    /// this crate matches on a protocol kind.
    pub allows: Vec<String>,
    pub lease: LeaseBlock,
    /// One noun phrase, from the limb's own card. Model facing prose, written
    /// by the limb author for a reader who has never seen this product.
    pub what: &'static str,
    /// The sentence that tells an agent when NOT to use this limb. A desktop
    /// limb names its terminal sibling; a terminal limb has nothing cheaper to
    /// steer toward and says nothing.
    pub steer_away: Option<&'static str>,
    /// Whether pixels can be read here at all. False means `dvv_screen` will
    /// refuse, and saying so up front is cheaper than a refused call.
    pub has_mirror: bool,
}

/// A size, in the unit `grounding` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Size {
    pub width: u16,
    pub height: u16,
}

/// The stand down trailer (`04 §4.4`).
///
/// The thing MCP forces us to add. D5 says a human outranks an agent and taking
/// the wheel needs no application code, and `agent-lease` implements that. But
/// an agent driving through MCP has no callbacks: it sees tool results and
/// nothing else, and a yield that exists only as a callback is a yield the most
/// likely consumer cannot observe at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlYield {
    pub limb_id: String,
    pub reason: String,
    pub by_label: Option<String>,
    /// A spelled out boolean rather than a `reason` string to pattern match.
    /// The model has to get one decision right and only one.
    pub human_took_over: bool,
    /// What this call had started and did not finish.
    pub interrupted: Vec<String>,
    pub advice: &'static str,
}

/// What a control call did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlReport {
    pub limb_id: String,
    pub action: String,
    pub outcome: String,
    /// The staleness token to quote back on release. `None` when nothing was
    /// granted.
    pub lease_id: Option<u64>,
    pub held: bool,
    pub view: LeaseView,
    /// What the plane put on the wire to discharge the release a lease change
    /// owes the limb (`00 R11`). Reported rather than logged, so a caller can
    /// assert the ordering.
    pub released: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control_yield: Option<ControlYield>,
    /// The lease DeskVNCViewer keeps for the session, shared by every agent
    /// and the person at the window: `holder` (kind, label, since,
    /// heldForMs, idleForMs), `queue`, `changesInMs`, `timers`. Absent when
    /// the application keeps none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared: Option<serde_json::Value>,
}

/// What the stop path did (`00 R13`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StopReport {
    pub limb_id: String,
    /// In order. A zero mask pointer, then every key.
    pub released: Vec<String>,
    /// Which in flight intents were withdrawn.
    pub cancelled: Vec<u64>,
    pub phase: String,
    /// Always false. Stopping revokes the wheel; it does not close the machine.
    /// `04 §5.4`: a revoked agent that had a build running should not take the
    /// build with it.
    pub limb_closed: bool,
}

/// One attachment's view of the world.
pub struct Plane {
    registry: LimbRegistry,
    /// Behind a lock so a local grant can be re-issued when the application
    /// has saved a machine this process has not heard of: see
    /// [`Plane::widen_local_grant`]. Every other grant is fixed for life.
    grant: Mutex<Arc<Grant>>,
    /// The grant's id, which never changes, kept apart so a lease can borrow
    /// it without holding the lock above.
    grant_id: limb_core::party::GrantId,
    /// Issued by [`Plane::local`], whose hosts are "every machine the
    /// application has saved" rather than a list a person approved.
    local: bool,
    source: Arc<dyn SessionSource>,
    watch: broadcast::Sender<WatchEvent>,
    /// Intent ids this attachment has on the wire, per limb.
    inflight: Mutex<BTreeMap<String, BTreeSet<u64>>>,
    /// The staleness token per limb, for the release.
    leases: Mutex<BTreeMap<String, LeaseId>>,
    /// The generation of the last observation this adapter served, per limb.
    /// See the module comment for why this is allowed to live here.
    observed_at: Mutex<BTreeMap<String, GeometryGeneration>>,
    /// What each limb's attachment rested on when it was made, from
    /// [`SessionSource::attachment_basis`].
    attached_on: Mutex<BTreeMap<String, String>>,
    groups: Mutex<BTreeMap<String, Vec<LimbId>>>,
    group_seq: Mutex<u64>,
    /// The size this crate handed to [`Attach`], per limb. See [`Plane::size_of`].
    sizes: Mutex<BTreeMap<String, (u16, u16)>>,
    /// Limbs attached only because a call named an available one, oldest
    /// first. A limb `dvv_open` asked for is not here. See [`Plane::make_room`].
    adopted: Mutex<Vec<String>>,
    /// The label everyone else is shown when this attachment holds a lease.
    /// `08 §5.5` makes it a safety property rather than a nicety: a pane whose
    /// limb is held by an agent says so, visibly, always.
    label: String,
}

/// The grant [`Plane::local`] issues: Operator plus Exec, over every machine
/// the source has saved, read now.
///
/// `need` says whether reading the saved machines may start DeskVNCViewer.
/// When the process starts it may not ([`Plane::local`]), and an open that
/// names a host the grant lacks may, since that agent asked for a machine.
fn local_grant(source: &dyn SessionSource, need: Need) -> Result<Grant, ToolError> {
    let hosts = match need {
        Need::Start => source.hosts().unwrap_or_default(),
        Need::Running => source.hosts_if_running(),
    };
    let hosts: Vec<String> = hosts.into_iter().map(|host| host.address).collect();
    let hosts = if hosts.is_empty() {
        // `Grant::issue` refuses a grant over no machines, and correctly: a
        // grant that can do nothing, issued silently, presents later as
        // every intent being refused for a reason nobody wrote down.
        vec!["no-machine.invalid".to_string()]
    } else {
        hosts
    };
    let capabilities = limb_core::capability::RoleBundle::Operator
        .expand()
        .with(Capability::Exec);
    Grant::issue("att_local", capabilities, hosts)
        .map_err(|error| ToolError::new(codes::POLICY_DENIED, error.to_string()))
}

impl Plane {
    /// A plane over one grant and one source.
    pub fn new(grant: Grant, source: Arc<dyn SessionSource>, config: PlaneConfig) -> Plane {
        let (watch, _) = broadcast::channel(WATCH_BUFFER);
        let label = format!("agent {}", grant.id());
        Plane {
            registry: LimbRegistry::new(config),
            grant_id: grant.id().clone(),
            grant: Mutex::new(Arc::new(grant)),
            local: false,
            source,
            watch,
            inflight: Mutex::new(BTreeMap::new()),
            leases: Mutex::new(BTreeMap::new()),
            observed_at: Mutex::new(BTreeMap::new()),
            attached_on: Mutex::new(BTreeMap::new()),
            groups: Mutex::new(BTreeMap::new()),
            group_seq: Mutex::new(0),
            sizes: Mutex::new(BTreeMap::new()),
            adopted: Mutex::new(Vec::new()),
            label,
        }
    }

    /// A plane over this source, granted over the hosts the source publishes.
    ///
    /// **This is not the grant `04 §5` specifies and it does not pretend to
    /// be.** That one is minted by a person clicking Approve in
    /// DeskVNCViewer, written to a file at mode 0600, and referenced by path so
    /// the secret never crosses argv or the environment. None of that exists
    /// until the shell wiring lands, and a build that invented a token would be
    /// building the one thing `04 §5.2` is careful to say a client must not:
    /// authority nobody approved.
    ///
    /// So the scope here is the hosts the SOURCE already publishes and nothing
    /// else: the saved library plus whatever DeskVNCViewer already has open.
    /// With no plane running that list is empty, a placeholder that matches no
    /// real machine takes its place, and every call fails at the host check
    /// naming the host, which is the correct failure.
    ///
    /// That scope is what [`Plane::open`] checks BEFORE it asks the source for
    /// anything, and the ordering matters now that a source can genuinely open
    /// a machine: `00 R19` says an agent may only touch a machine somebody
    /// allowed it to, and a check made on the way back is a check made after
    /// the connection.
    ///
    /// The capabilities are the operator bundle plus `exec` named literally.
    /// `exec` is in no role bundle by design and can only be granted by naming
    /// the string, which is BrowserGlass's treatment of `evaluate` copied for
    /// the same reason: a capability nobody can ever hold is a capability
    /// nobody reviews.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the grant cannot be issued.
    pub fn local(source: Arc<dyn SessionSource>) -> Result<Plane, ToolError> {
        // Never starts DeskVNCViewer: an MCP client starts this process when
        // it starts, and `initialize` waited on the application coming up
        // while a window opened that nobody asked for. A grant read before
        // the application runs is widened on the first open.
        let grant = local_grant(source.as_ref(), Need::Running)?;
        let mut plane = Plane::new(grant, source, PlaneConfig::default());
        plane.local = true;
        Ok(plane)
    }

    /// Re-issue a local grant that does not yet name `host`.
    ///
    /// A local grant is "every machine the application has saved", read once
    /// when this process starts. An agent started before DeskVNCViewer, which
    /// is how an MCP client usually starts, read an empty list and could open
    /// nothing for the rest of its life, and the same was true of any machine
    /// saved after the agent started. So an open that names a host the grant
    /// lacks asks the application again first. A grant a person approved is
    /// never widened.
    fn widen_local_grant(&self, host: &str) {
        if !self.local || self.grant().allows_host(host) {
            return;
        }
        if let Ok(fresh) = local_grant(self.source.as_ref(), Need::Start) {
            *lock(&self.grant) = Arc::new(fresh);
        }
    }

    /// What this attachment may do, and where.
    pub fn grant(&self) -> Arc<Grant> {
        lock(&self.grant).clone()
    }

    /// One sentence naming where limbs come from in this process.
    pub fn source_description(&self) -> &'static str {
        self.source.describe()
    }

    /// One file operation on a limb's own SFTP sidecar.
    ///
    /// The grant is checked here and it is checked split: `files.read` lists
    /// and downloads, `files.write` uploads, renames, removes and makes
    /// directories, and neither half implies the other. [`FileOp::capability`]
    /// is the one table that decides which is which.
    ///
    /// Two things this deliberately does NOT do.
    ///
    /// **It does not take the control lease.** A lease is arbitration over who
    /// is driving a screen, and two parties copying two different files off one
    /// machine do not collide the way two parties moving one pointer do. The
    /// check that matters is still made, one layer down: the shell refuses
    /// every file verb on an attachment a person revoked, because somebody who
    /// took the wheel has taken the machine and not just its pointer.
    ///
    /// **It does not ask the limb whether it can move files.** Whether SFTP
    /// works is a property of the MACHINE, which is whether it runs an SSH
    /// server this app can authenticate to, and not of the protocol its screen
    /// happens to arrive on. A static capability set here would be a claim
    /// this crate has no way to back. The shell asks the real machine and
    /// refuses with a reason when the answer is no.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] carrying the grant's own refusal, or the source's.
    pub fn files(&self, limb: &AttachedLimb, op: &FileOp) -> Result<FileOutcome, ToolError> {
        self.require(op.capability(), op.name())?;
        self.source.files(limb.id(), op)
    }

    /// A new watcher. Every event from now on, and a lag report if it falls
    /// behind (`00 R24`: never silently).
    pub fn subscribe(&self) -> broadcast::Receiver<WatchEvent> {
        self.watch.subscribe()
    }

    /// This attachment, as arbitration sees it.
    ///
    /// [`HolderKind::Agent`], which is the bottom of the ladder, and that is
    /// the point: a person outranks an agent by default, so "the human takes
    /// the wheel" needs no application code anywhere above `agent-lease`.
    pub fn party(&self) -> Party {
        Party::new(self.grant_id.clone(), HolderKind::Agent, self.label.clone())
    }

    fn party_id(&self) -> &PartyId {
        &self.grant_id
    }

    /// Saved machines and discovered ones, never a secret.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the grant does not carry `hosts.read`, or when the
    /// source cannot reach the library.
    pub fn hosts(&self) -> Result<Vec<HostRecord>, ToolError> {
        self.require(Capability::HostsRead, "reading the machine library")?;
        self.source.hosts()
    }

    /// Every limb this attachment can see, as `dvv_status` would find each.
    ///
    /// The registry alone is not the answer. When the person pressed End
    /// session in DeskVNC Support, `dvv limbs` went on listing the limb as
    /// connected for 15 s and more while `dvv status` on it said LIMB_GONE,
    /// because only [`Plane::resolve`] asks whether the relay is still there
    /// and the application still has the session. So each limb is resolved
    /// here as status resolves it, and one status would call gone is left out.
    /// Any other refusal leaves the limb listed as it was: the limb is there,
    /// and the refusal is for the call that acts on it to report.
    pub fn limbs(&self) -> Vec<LimbCard> {
        self.registry
            .list()
            .iter()
            .filter_map(|limb| {
                let selector = Selector {
                    limb_id: Some(limb.id().to_string()),
                    ..Selector::default()
                };
                match self.resolve(&selector) {
                    Ok(resolved) => Some(self.card(&resolved)),
                    Err(gone) if gone.code == codes::LIMB_GONE => None,
                    Err(_) => Some(self.card(limb)),
                }
            })
            .collect()
    }

    /// Bring one machine under the plane.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] from the source, or from the plane's own admission
    /// control, the host check and the slot check, each naming what the caller
    /// can do about it.
    pub fn open(&self, request: &OpenRequest) -> Result<LimbCard, ToolError> {
        let card = self.attach_limb(request)?;
        // Asked for by name, so it is this agent's now even if it was adopted
        // first, and it is never let go to make room for another.
        lock(&self.adopted).retain(|id| *id != card.limb_id);
        Ok(card)
    }

    /// [`Plane::open`], for a call that names an available limb rather than
    /// asking for one. The limb is remembered as adopted, so it can be let go
    /// again when the agent needs the room for a machine it asked for.
    fn adopt_limb(&self, request: &OpenRequest) -> Result<LimbCard, ToolError> {
        let card = self.attach_limb(request)?;
        let mut adopted = lock(&self.adopted);
        if !adopted.contains(&card.limb_id) {
            adopted.push(card.limb_id.clone());
        }
        Ok(card)
    }

    fn attach_limb(&self, request: &OpenRequest) -> Result<LimbCard, ToolError> {
        // A limb id, as `dvv limbs` lists one, names a session that is open
        // already, so it is attached as any verb naming it would be.
        if let Some(limb) = request
            .host_id
            .as_deref()
            .and_then(|id| LimbId::from_caller(id).ok())
        {
            return match self.adopt_or_why(&limb)? {
                Some(attached) => Ok(self.card(&attached)),
                None => Err(ToolError::bad_request(format!(
                    "{limb} is not open in DeskVNCViewer, so there is no session to attach; dvv connections lists the connections that are, and dvv hosts the machines that can be opened"
                ))),
            };
        }
        let named = self.by_label(request)?;
        let request = named.as_ref().unwrap_or(request);
        if request.host_id.is_some() && request.protocol.is_some() {
            return Err(ToolError::bad_request(
                "protocol is refused beside hostId: with a saved machine the protocol is read from the machine, and overriding it would dial the wrong protocol at an endpoint somebody configured for something else",
            ));
        }
        // BEFORE the source is asked, and that ordering is the whole point now
        // that a source can genuinely open a machine. `LimbRegistry::attach`
        // makes both of these checks too, but it makes them on the way back,
        // which was harmless while an open could only adopt a session somebody
        // had already opened and is not harmless when it dials. `00 R19`: a
        // host outside the grant is refused before anything connects.
        self.require(Capability::Open, "opening a connection")?;
        let host = self.host_for(request)?;
        self.widen_local_grant(&host);
        let grant = self.grant();
        if !grant.allows_host(&host) {
            let refusal = grant.host_refusal(&host);
            return Err(ToolError::new(codes::POLICY_DENIED, refusal.to_string()));
        }
        // Before the source is asked too, for the same reason: the source can
        // dial, and an open that is refused for room after it dialled leaves a
        // session behind that nothing here is attached to.
        self.make_room(request)?;
        let attach = self.source.open(request)?;
        let host = attach.host.clone();
        let size = attach.size;
        let attached = self.registry.attach(&grant, attach)?;
        // `00 R51b`'s last hop. The relay thread carrying a native intent over
        // the socket needs somewhere to deliver the driver's answer, and this
        // is the attachment it delivers to. Registered here rather than in
        // `build_attach` because this is the first point at which the
        // attachment exists at all.
        register_answerable(&attached);
        lock(&self.sizes).insert(attached.id().to_string(), size);
        match self.source.attachment_basis(attached.id()) {
            Some(basis) => lock(&self.attached_on).insert(attached.id().to_string(), basis),
            None => lock(&self.attached_on).remove(attached.id().as_str()),
        };
        self.refresh(&attached);
        let _ = self.watch.send(WatchEvent::Attached {
            limb_id: attached.id().to_string(),
            protocol: attached.protocol().to_string(),
            host,
        });
        Ok(self.card(&attached))
    }

    /// Make sure one more limb fits under `max_driven_limbs`.
    ///
    /// The cap counts every limb attached here, and a limb gets attached just
    /// by a call naming one `dvv_limbs` listed as available: a status read to
    /// learn which window is which is enough. So an agent that looked at four
    /// sessions the person had open could not open the one machine it was
    /// asked to work on. Such a limb is the person's session, it stays open
    /// in their pane whatever happens here, and naming it again attaches it
    /// again. So when there is no room, the oldest one this agent adopted and
    /// is not driving (no wheel held, nothing in flight) is let go to make
    /// room. A limb the agent opened, or is driving, is never let go here.
    ///
    /// # Errors
    ///
    /// `TOO_MANY_LIMBS` when every attached limb is one the agent opened or is
    /// driving, naming them and how to free one.
    fn make_room(&self, request: &OpenRequest) -> Result<(), ToolError> {
        let limit = self.registry.config().max_driven_limbs;
        let limbs = self.registry.list();
        // A limb already attached for this machine and slot is handed back by
        // the registry and costs no room.
        if limbs.len() < limit
            || limbs
                .iter()
                .any(|limb| limb.slot() == request.slot && names_machine(request, limb.machine()))
        {
            return Ok(());
        }
        let spare = lock(&self.adopted)
            .iter()
            .find(|id| self.not_driving(id))
            .cloned();
        if let Some(id) = spare {
            tracing::info!(limb = %id, "let go of an adopted connection nothing was driving, to make room");
            return self.let_go(&id);
        }
        let held: Vec<String> = limbs
            .iter()
            .map(|limb| format!("{} ({})", limb.id(), limb.host()))
            .collect();
        Err(ToolError::new(
            codes::TOO_MANY_LIMBS,
            format!(
                "this agent drives at most {limit} connections at once and has {} attached: {}. Nothing was dialled. Free one with dvv_close on a connectionId you are finished with; on a connection the person opened that only detaches it and their session stays open in DeskVNCViewer. Then call dvv_open again",
                limbs.len(),
                held.join(", ")
            ),
        ))
    }

    /// Whether this agent is doing nothing with a limb: no wheel held and no
    /// intent in flight.
    fn not_driving(&self, id: &str) -> bool {
        !lock(&self.leases).contains_key(id)
            && lock(&self.inflight)
                .get(id)
                .is_none_or(|intents| intents.is_empty())
    }

    /// Close a limb: let go of it here, and end its session in the
    /// application where that session is this agent's to end.
    ///
    /// Works on a limb `dvv_limbs` lists as available as well as on one that
    /// is attached, because the listing says an available limb can be passed
    /// to any tool. Closing a limb that is already gone is an ordinary
    /// success, as the manifest says.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the grant does not carry `close`, or from the
    /// application.
    pub fn close(&self, id: &str) -> Result<Option<SessionClosed>, ToolError> {
        let limb_id = LimbId::from_caller(id)
            .map_err(|e| ToolError::new(codes::BAD_REQUEST, e.to_string()))?;
        self.require(Capability::Close, "closing a connection")?;
        if let Some(limb) = self.registry.get(&limb_id) {
            for intent in self.inflight_ids(limb.id().as_str()) {
                limb.cancel_running(limb_core::intent::IntentId(intent));
            }
        }
        let session = self.source.close(&limb_id)?;
        if self.registry.get(&limb_id).is_some() {
            self.let_go(id)?;
        }
        Ok(session)
    }

    /// Take a limb out of the registry and leave its session as it is.
    ///
    /// Every outstanding intent is withdrawn first, because `02 §6.2` owes a
    /// settlement on a close and an intent that ends silently forces every
    /// agent to carry its own timeout for every call. What a holder that is
    /// going away does with the limbs it held: the person keeps the sessions.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when nothing is attached under that id, or when the
    /// grant does not carry `close`.
    pub fn let_go(&self, id: &str) -> Result<(), ToolError> {
        let limb_id = LimbId::from_caller(id)
            .map_err(|e| ToolError::new(codes::BAD_REQUEST, e.to_string()))?;
        if let Some(limb) = self.registry.get(&limb_id) {
            for intent in self.inflight_ids(limb.id().as_str()) {
                limb.cancel_running(limb_core::intent::IntentId(intent));
            }
        }
        self.registry.detach(&self.grant(), &limb_id)?;
        forget_answerable(id);
        lock(&self.adopted).retain(|adopted| adopted != id);
        lock(&self.leases).remove(id);
        lock(&self.inflight).remove(id);
        lock(&self.observed_at).remove(id);
        lock(&self.sizes).remove(id);
        let _ = self.watch.send(WatchEvent::Detached {
            limb_id: id.to_string(),
        });
        Ok(())
    }

    /// Drop what this attachment knew about a limb whose relay has gone.
    ///
    /// What [`Plane::close`] clears, without the `close` capability and
    /// without detaching: nothing is being closed, the session is still open
    /// in the application, and the registry replaces the limb itself when it
    /// is attached again. The lease id goes too, because it was granted on
    /// the limb being replaced and a release against it would name a lease
    /// that no longer exists.
    fn forget_severed(&self, limb: &AttachedLimb) {
        let id = limb.id().as_str();
        for intent in self.inflight_ids(id) {
            limb.cancel_running(limb_core::intent::IntentId(intent));
        }
        tracing::warn!(limb = %id, "the relay for this connection had stopped, so it is attached again");
        forget_answerable(id);
        lock(&self.leases).remove(id);
        lock(&self.inflight).remove(id);
        lock(&self.observed_at).remove(id);
    }

    /// Whether what this limb's attachment rested on has changed.
    fn stale(&self, limb: &AttachedLimb) -> bool {
        let id = limb.id().as_str();
        let Some(then) = lock(&self.attached_on).get(id).cloned() else {
            return false;
        };
        // No round trip here: this runs on every call. The session id part
        // is refreshed whenever the application is asked what it has open.
        self.source
            .attachment_basis(limb.id())
            .is_some_and(|now| now != then)
    }

    /// Attach a limb again whose attachment the application no longer holds.
    /// `None` when it cannot be, and the old limb is then used as it was.
    fn reattach(&self, limb: &AttachedLimb) -> Option<AttachedLimb> {
        // Only when the application still has the session open: otherwise
        // there is nothing to attach to, and dropping the limb here would
        // only turn a refusal the agent can read into a missing limb.
        if !self
            .source
            .live()
            .iter()
            .any(|s| s.limb_id == limb.id().as_str())
        {
            return None;
        }
        tracing::warn!(limb = %limb.id(), "the application no longer holds this attachment, so it is attached again");
        self.forget_severed(limb);
        self.registry.detach(&self.grant(), limb.id()).ok()?;
        lock(&self.attached_on).remove(limb.id().as_str());
        self.adopt(limb.id())
    }

    /// Which limb a call is aimed at.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] naming `dvv_limbs` when the selector picks nothing, and
    /// naming `dvv_group_list` when a group member index is out of range. Never
    /// a default guess: acting on the wrong machine is the failure this whole
    /// design is built to avoid.
    pub fn resolve(&self, selector: &Selector) -> Result<AttachedLimb, ToolError> {
        if let Some(id) = &selector.limb_id {
            let limb_id = LimbId::from_caller(id)
                .map_err(|e| ToolError::new(codes::BAD_REQUEST, e.to_string()))?;
            match self.registry.get(&limb_id) {
                // The application dropped this attachment (a new connection
                // to it, or the session behind the limb was replaced after a
                // drop) while the limb here still reads connected. Every call
                // would be refused as not attached, so it is attached again.
                Some(limb) if !limb.is_severed() && self.stale(&limb) => {
                    if let Some(fresh) = self.reattach(&limb) {
                        return Ok(fresh);
                    }
                }
                Some(limb) if !limb.is_severed() => return Ok(limb),
                // The relay that carried this limb's commands has stopped,
                // which it does when the application refuses one with
                // LEASE_REVOKED or LIMB_GONE. Kept, the limb went on reading
                // connected and settled every intent `link-lost`, for as long
                // as a holder lived. So what this attachment knew about it is
                // dropped and the session is adopted again, with a new relay.
                Some(limb) => self.forget_severed(&limb),
                None => {}
            }
            // The application's own refusal, when it gave one: a Boundary
            // computer whose person has not allowed the helper's tools, or a
            // session still connecting, is not the same as a machine that is
            // not open, and saying LIMB_GONE for all three sent agents to
            // reopen a machine that was there.
            return self.adopt_or_why(&limb_id)?.ok_or_else(|| {
                ToolError::new(
                    codes::LIMB_GONE,
                    format!("{id} is not open in DeskVNCViewer. Call dvv_connections for what is open, or dvv_open with a hostId from dvv_hosts to open it again"),
                )
            });
        }
        if let Some(group) = &selector.group_id {
            let member = selector.member.as_deref().ok_or_else(|| {
                ToolError::bad_request(
                    "member is required when groupId is given: it is an index from dvv_group_list, or a connectionId",
                )
            })?;
            return self.group_member(group, member);
        }
        let mut limbs = self.registry.list();
        match limbs.len() {
            1 => Ok(limbs.remove(0)),
            0 => Err(ToolError::new(
                codes::LIMB_GONE,
                "no connection is attached, so there is nothing to act on. Open one with dvv_open, or ask the user to open a machine in DeskVNCViewer",
            )),
            n => Err(ToolError::bad_request(format!(
                "connectionId is required: {n} connections are attached and defaulting would act on the wrong machine. Call dvv_connections and name one"
            ))),
        }
    }

    /// Attach a session the application already has open under this id.
    ///
    /// The id is derived from the machine and the slot, so it is the same in
    /// every process. An agent that restarted, or a CLI verb in a new process,
    /// names the limb it was using and gets it back with no open call and
    /// without the person doing anything. The attachment is new, so the
    /// typing fence still wants one screen read before the first keystroke.
    fn adopt(&self, id: &LimbId) -> Option<AttachedLimb> {
        self.adopt_or_why(id).ok().flatten()
    }

    /// [`Plane::adopt`], with the application's reason when it refused.
    ///
    /// `Ok(None)` when the application does not have this limb open.
    fn adopt_or_why(&self, id: &LimbId) -> Result<Option<AttachedLimb>, ToolError> {
        let Some(live) = self
            .source
            .live()
            .into_iter()
            .find(|session| session.limb_id == id.as_str())
        else {
            return Ok(None);
        };
        let Some(protocol) = ProtocolKind::parse(&live.protocol) else {
            return Ok(None);
        };
        // A terminal has no framebuffer to mirror, so it is not asked for one.
        let perceive = protocol != ProtocolKind::Ssh;
        let request = match live.host_id {
            Some(host_id) => OpenRequest {
                host_id: Some(host_id),
                slot: Slot(live.slot),
                perceive,
                ..OpenRequest::default()
            },
            None => OpenRequest {
                address: Some(live.host),
                port: Some(live.port),
                protocol: Some(protocol),
                slot: Slot(live.slot),
                perceive,
                ..OpenRequest::default()
            },
        };
        match self.adopt_limb(&request) {
            // Naming a limb the application already has open attaches it, and
            // a mirror is asked for so a later screen read can be answered.
            // The mirror is a convenience here, not what the caller asked
            // for: `dvv status` reads no pixels at all. So when the budget
            // refuses one (a desktop larger than it, or too many mirrors out
            // already), the limb is still attached, without a mirror, and a
            // screen read on it says so. Refusing the whole attach used to
            // make even `dvv status` fail with BUDGET_REFUSED on a 4096x2304
            // iMac.
            Err(refused) if request.perceive && refused.code == codes::BUDGET_REFUSED => {
                tracing::info!(limb = %id, why = %refused.message, "attaching without a mirror");
                self.adopt_limb(&OpenRequest {
                    perceive: false,
                    ..request
                })?;
            }
            other => {
                other?;
            }
        }
        Ok(self.registry.get(id))
    }

    /// Sessions the application has open that this attachment has not
    /// attached, so `dvv_limbs` can show them.
    pub fn available(&self) -> Vec<LiveSession> {
        let mine: BTreeSet<String> = self
            .registry
            .list()
            .iter()
            .map(|limb| limb.id().to_string())
            .collect();
        self.source
            .live()
            .into_iter()
            .filter(|session| !mine.contains(&session.limb_id))
            .collect()
    }

    /// The text the remote machine behind this limb last copied.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the grant does not carry `clipboard.read`, or
    /// from the source.
    pub fn remote_clipboard(&self, limb: &AttachedLimb) -> Result<Option<RemoteClip>, ToolError> {
        self.require(Capability::ClipboardRead, "reading the remote clipboard")?;
        self.source.remote_clipboard(limb.id())
    }

    /// Ask this limb's session to repaint or reconnect.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] from the source.
    pub fn nudge(&self, limb: &AttachedLimb, nudge: Nudge) -> Result<(), ToolError> {
        self.require(Capability::View, "recovering a session")?;
        self.source.nudge(limb.id(), nudge)
    }

    /// Take whatever the source has learned about this limb's lifecycle.
    ///
    /// Called before every read and every dispatch rather than on a timer,
    /// because a state that is only refreshed on a timer is a state that is
    /// wrong for the length of the timer, and the thing it decides is whether
    /// to put a click on a reconnecting socket.
    pub fn refresh(&self, limb: &AttachedLimb) {
        if let Some(state) = self.source.state(limb.id()) {
            limb.note_state(state);
        }
    }

    /// Wait until the limb reports connected, true when it did.
    ///
    /// Asks the source each time round. The limb's copy of its state is only
    /// refreshed when something asks for it, and a connected wait inside the
    /// plane reads that copy: after a reconnect it read the reconnecting
    /// state for its whole timeout, so a screen read that had to reconnect a
    /// 4K Mac sat 15 s after the session was back. A wait that ran out also
    /// came back as connected, because a timeout is not a refusal; this says
    /// false then.
    pub async fn until_connected(&self, limb: &AttachedLimb, timeout: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            self.refresh(limb);
            if matches!(limb.state(), SessionState::Connected) {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    /// One limb, as a card.
    pub fn card(&self, limb: &AttachedLimb) -> LimbCard {
        self.refresh(limb);
        let offered = limb.offered();
        let allows = offered.intersect(self.grant().capabilities());
        let card = limb.limb().describe();
        let (width, height) = self.size_of(limb);
        LimbCard {
            limb_id: limb.id().to_string(),
            protocol: limb.protocol().to_string(),
            host: limb.host().to_string(),
            slot: limb.slot().0,
            state: state_json(&limb.state()),
            size: Size { width, height },
            grounding: grounding_name(limb.limb().grounding()),
            geometry_generation: limb.generation().get(),
            offers: offered.iter().map(|c| c.to_string()).collect(),
            allows: allows.iter().map(|c| c.to_string()).collect(),
            lease: self.lease_block(limb),
            what: card.what,
            steer_away: card.steer_away,
            has_mirror: limb.observatory().has_frames(),
        }
    }

    /// The full observation object (`15 §2.2`).
    ///
    /// Serving one records the generation it carried, which is what a later
    /// unfenced actuation is stamped with. See the module comment.
    pub fn observe(&self, limb: &AttachedLimb, frame: Option<FrameBlock>) -> Observation {
        self.refresh(limb);
        let generation = limb.generation();
        lock(&self.observed_at).insert(limb.id().to_string(), generation);
        let (width, height) = self.size_of(limb);
        let perception = limb.limb().perception();
        Observation {
            schema: SCHEMA,
            limb_id: limb.id().to_string(),
            protocol: limb.protocol().to_string(),
            captured_at: clock::unix_millis(),
            state: state_json(&limb.state()),
            geometry: Geometry {
                generation: generation.get(),
                space: Space {
                    width,
                    height,
                    unit: match limb.limb().grounding() {
                        Grounding::Cells => "cells",
                        _ => "pixels",
                    },
                },
                // Empty until the shell hands the plane a `ScreenLayout`, and
                // an empty list means the whole framebuffer is one display,
                // which is what a server without ExtendedDesktopSize gives.
                screens: Vec::<Screen>::new(),
                // False, always, until the shell wiring lands. On VNC it is
                // false for ever: RFB never says which monitor is primary, and
                // an agent reading three screens all false as "no primary
                // monitor" has made a wrong decision from a true field.
                primary_known: false,
            },
            frame,
            locks: Observation::pending(),
            damage: match limb.observatory().damage_now() {
                Some(damage) => {
                    limb_core::availability::Availability::live(crate::observation::Damage {
                        union: damage.bounds.into(),
                        rects: damage.rects.len() as u32,
                        coverage: damage.coverage,
                    })
                }
                None => limb_core::availability::Availability::unknown(
                    "no damage has arrived on this connection yet, and an absence of damage is not evidence the screen is still: a server whose damage tracking cannot be trusted sends nothing either",
                ),
            },
            desktop_name: Observation::pending(),
            session: None,
            terminal: perception.cells.then(|| crate::observation::TerminalBlock {
                cols: width,
                rows: height,
                alt_screen: Observation::pending(),
                bracketed_paste: Observation::pending(),
                mouse_reporting: Observation::pending(),
            }),
            last_error: Observation::pending(),
            lease: self.lease_block(limb),
            signals: self.signals(limb),
            untrusted: true,
        }
    }

    /// Which negotiated signals this session has (`00 R34`).
    ///
    /// Every entry `unknown` in this build except `window_structure`, which is
    /// absent and cannot be anything else. Reported rather than omitted,
    /// because "we do not know yet" and "the far side does not do it" are
    /// different claims and an agent should treat them differently: the first
    /// may resolve and the second is permanent for this session.
    pub fn signals(&self, limb: &AttachedLimb) -> SignalReport {
        let mut report = SignalReport::default();
        let perception = limb.limb().perception();
        if !perception.cells {
            report.alt_screen = limb_core::availability::SignalState::absent(
                "this connection has no character grid, so there is no alternate screen to be in",
            );
        }
        if limb.protocol() != ProtocolKind::Rdp {
            report.errinfo = limb_core::availability::SignalState::absent(
                "the ERRINFO_ space is RDP's and does not exist on this protocol",
            );
        }
        report
    }

    /// Ask for the wheel, and wait for it up to `wait`.
    ///
    /// Two leases are asked, in order. First the one DeskVNCViewer keeps for
    /// the session, which every agent process and the person at the window
    /// share: this asks it, and while somebody else has it, asks again every
    /// 400 ms (which is also what keeps this agent's place in the queue) until
    /// it is granted or `wait` runs out. The holder is told somebody is waiting
    /// by the queue in every status it reads, and if it sends no input for the
    /// contended idle time the wheel passes here. Then this process's own
    /// lease, which only this agent uses and which carries the release a
    /// lease change owes the limb, buttons before keys.
    ///
    /// `wait` of `None` or zero asks once and does not wait.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the grant does not carry `control`, or when the
    /// wheel did not come within `wait`. The sentence says who has it, how
    /// long they have been idle, and when it can come here.
    pub async fn acquire(
        &self,
        limb: &AttachedLimb,
        reason: Option<String>,
        wait: Option<std::time::Duration>,
    ) -> Result<ControlReport, ToolError> {
        self.require(Capability::Control, "holding the control lease")?;
        let shared = self
            .acquire_shared(limb, wait.unwrap_or_default(), reason.as_deref())
            .await?;
        let (transition, released) = self.acquire_local(limb, reason).await?;
        let lease_id = match &transition.outcome {
            LeaseOutcome::Granted { lease_id, .. } | LeaseOutcome::Renewed { lease_id } => {
                Some(lease_id.as_u64())
            }
            _ => None,
        };
        Ok(self.control_report(
            limb,
            "acquire",
            outcome_name(&transition.outcome),
            lease_id,
            released,
            shared,
        ))
    }

    /// The shared half of [`Plane::acquire`]. `None` when the source keeps no
    /// shared lease.
    async fn acquire_shared(
        &self,
        limb: &AttachedLimb,
        wait: std::time::Duration,
        reason: Option<&str>,
    ) -> Result<Option<serde_json::Value>, ToolError> {
        let label = agent_label();
        let started = std::time::Instant::now();
        loop {
            let Some(answer) = self.source.shared_lease(
                limb.id(),
                LeaseAsk::Acquire {
                    label: &label,
                    reason,
                },
            ) else {
                return Ok(None);
            };
            let answer = answer?;
            if answer["granted"].as_bool() == Some(true) {
                return Ok(Some(answer));
            }
            // The person using the machine has answered: "not now", or
            // requests are muted. Waiting on would only ask them again, so
            // the answer comes back now, with when it is worth asking again.
            if matches!(answer["answer"].as_str(), Some("not-now" | "muted")) {
                let why = answer["why"]
                    .as_str()
                    .unwrap_or("the person using this machine said not now")
                    .trim_end_matches('.');
                return Err(ToolError::new(codes::LEASE_NOT_HELD, format!("{why}.")));
            }
            let waited = started.elapsed();
            if waited >= wait {
                // Out of the queue, so a waiter that gave up is not handed a
                // machine it is no longer watching.
                let _ = self.source.shared_lease(limb.id(), LeaseAsk::Release);
                let why = answer["why"]
                    .as_str()
                    .unwrap_or("somebody else has the wheel")
                    .trim_end_matches('.');
                let waited = if wait.is_zero() {
                    "This call did not wait (waitMs 0).".to_string()
                } else {
                    format!("This call waited {} s for it.", waited.as_secs())
                };
                return Err(ToolError::new(
                    codes::LEASE_NOT_HELD,
                    format!("{why}. {waited}"),
                ));
            }
            tokio::time::sleep(LEASE_POLL.min(wait - waited)).await;
        }
    }

    /// This process's own lease, which nobody but this agent asks. Granted at
    /// once unless a stop is in its quiet window.
    async fn acquire_local(
        &self,
        limb: &AttachedLimb,
        reason: Option<String>,
    ) -> Result<(agent_lease::LeaseTransition, Vec<String>), ToolError> {
        let now = clock::lease_now();
        let expiries = limb.tick(now);
        self.honour(limb, &expiries, now).await;

        let mut request = AcquireRequest::new(self.party());
        if let Some(reason) = reason {
            request = request.reason(reason);
        }
        let transition = limb.acquire(request, now).map_err(|e| {
            ToolError::new(
                codes::LEASE_NOT_HELD,
                format!("{e}; nothing was sent to {}", limb.id()),
            )
        })?;
        let released = self.honour(limb, &transition, now).await;
        if let LeaseOutcome::Granted { lease_id, .. } | LeaseOutcome::Renewed { lease_id } =
            &transition.outcome
        {
            lock(&self.leases).insert(limb.id().to_string(), *lease_id);
        }
        Ok((transition, released))
    }

    /// Make sure this agent may act on the limb before an action goes,
    /// waiting for the wheel if somebody else has it.
    ///
    /// Every action asks, so an agent never has to remember to, and never
    /// fails for having forgotten: the lease is let go by the timers when the
    /// agent stops acting, and asked for again by its next action. Pointer
    /// and keyboard actions ask the shared lease too; a command run or bytes
    /// to a terminal touch nothing a person at the screen is in the middle
    /// of, so they need only this process's own.
    async fn ensure_wheel(
        &self,
        limb: &AttachedLimb,
        kind: &IntentKind,
        reason: Option<String>,
    ) -> Result<(), ToolError> {
        if !kind.needs_control_lease()
            || !self
                .grant()
                .allows_all(limb_core::capability::CapabilitySet::of(&[
                    Capability::Control,
                ]))
        {
            // No lease needed, or no right to one: dispatch answers for it.
            return Ok(());
        }
        if uses_the_screen(kind) {
            self.acquire(limb, reason, Some(DEFAULT_LEASE_WAIT)).await?;
        } else if !limb.fencing(self.party_id()).is_allowed() {
            let _honoured = self.acquire_local(limb, None).await?;
        }
        Ok(())
    }

    /// Let go, of both leases.
    ///
    /// A release from a party that no longer holds the lease is an ordinary
    /// unchanged result, not an error, because a cleanup path has to be safe to
    /// call twice.
    pub async fn release(&self, limb: &AttachedLimb) -> ControlReport {
        let now = clock::lease_now();
        let held = lock(&self.leases).remove(limb.id().as_str());
        let transition = match held {
            Some(lease_id) => limb.release_lease(self.party_id(), lease_id, now),
            // Quoting a lease id we were never given would be a fencing check
            // reimplemented outside the crate that owns it, so a release with
            // nothing held asks arbitration with a token it cannot match and
            // gets `Unchanged`, which is the honest answer.
            None => limb.release_lease(self.party_id(), LeaseId::from_u64(0), now),
        };
        let released = self.honour(limb, &transition, now).await;
        let shared = self
            .source
            .shared_lease(limb.id(), LeaseAsk::Release)
            .and_then(Result::ok);
        self.control_report(
            limb,
            "release",
            outcome_name(&transition.outcome),
            None,
            released,
            shared,
        )
    }

    /// Where the lease is: who holds it, person or agent, since when, idle
    /// for how long, and who is waiting. No side effect but the tick.
    pub async fn control_status(&self, limb: &AttachedLimb) -> ControlReport {
        let now = clock::lease_now();
        let expiries = limb.tick(now);
        let released = self.honour(limb, &expiries, now).await;
        let shared = self
            .source
            .shared_lease(limb.id(), LeaseAsk::Status)
            .and_then(Result::ok);
        self.control_report(limb, "status", "unchanged", None, released, shared)
    }

    /// The panic chord, for one limb (`00 R13`).
    ///
    /// **A revocation, not a request.** The holder is gone the moment
    /// `force_release` returns and the queue is emptied, so every in flight
    /// intent stops at its next step rather than finishing the word. Then the
    /// release goes out: a zero mask pointer FIRST, then every key.
    ///
    /// There is no grace window, and BrowserGlass's own demo is why: it
    /// measures 2,008 ms for a polite handover, which is two seconds of
    /// somebody pressing a button labelled stop while nothing happens.
    ///
    /// The order inside this method is the whole of the ruling and it is worth
    /// reading in order:
    ///
    /// 1. `force_release`, which flips the fence synchronously. `dispatch`
    ///    re-checks the fence before EVERY command, so nothing more of the
    ///    holder's reaches the wire from this instant.
    /// 2. cancel every intent we know is running, so each settles rather than
    ///    ending silently.
    /// 3. `honour`, which sends the release the transition owes the limb.
    ///
    /// Step 1 before step 3 is not an optimisation. A release sent while the
    /// holder could still dispatch would be a release the holder's next
    /// keystroke undoes.
    pub async fn stop(&self, limb: &AttachedLimb) -> StopReport {
        let now = clock::lease_now();
        let transition = limb.force_release(now);

        let cancelled = self.inflight_ids(limb.id().as_str());
        for intent in &cancelled {
            limb.cancel_running(limb_core::intent::IntentId(*intent));
        }

        let released = self.honour(limb, &transition, now).await;
        lock(&self.leases).remove(limb.id().as_str());

        let _ = self.watch.send(WatchEvent::Stopped {
            limb_id: limb.id().to_string(),
            released: released.clone(),
            at: clock::unix_millis(),
        });
        StopReport {
            limb_id: limb.id().to_string(),
            released,
            cancelled,
            phase: format!("{:?}", transition.to).to_lowercase(),
            limb_closed: false,
        }
    }

    /// Dispatch one intent and answer for it.
    ///
    /// Never returns a settlement that did not happen: `AttachedLimb::dispatch`
    /// produces one on every path, and this method's only additions are the
    /// intent id, the fence, and telling the watchers.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] only for a coordinate intent with no generation and no
    /// prior observation. Everything else is a settlement, including a refusal,
    /// because a refusal is an ANSWER.
    pub async fn submit(
        &self,
        limb: &AttachedLimb,
        kind: IntentKind,
        generation: Option<u32>,
    ) -> Result<Settlement, ToolError> {
        self.submit_for(limb, kind, generation, None).await
    }

    /// [`Plane::submit`], with what the action is for. When the wheel has to
    /// be asked for and a person is using the machine, the reason is what
    /// they are shown.
    ///
    /// # Errors
    ///
    /// As [`Plane::submit`].
    pub async fn submit_for(
        &self,
        limb: &AttachedLimb,
        kind: IntentKind,
        generation: Option<u32>,
        reason: Option<String>,
    ) -> Result<Settlement, ToolError> {
        self.refresh(limb);
        let now = clock::lease_now();
        let expiries = limb.tick(now);
        self.honour(limb, &expiries, now).await;

        // The content fence, before the geometry one and before an intent id is
        // minted. Asked here rather than left to the shell alone because a
        // `Type` is LOWERED: by the time it reaches the socket it is two
        // keystrokes per character on a fire and forget channel, and a refusal
        // there would be a warning in a log while this call reported that the
        // text had been typed. Refusing the intent is the only way the agent
        // finds out, and `00 R7` is that an action that ends silently is worse
        // than one that fails loudly.
        //
        // It is not the check. The shell applies the same comparison again at
        // `limb.command`, at the last instant before a keystroke reaches the
        // session, because a window can open between this answer and the
        // keystrokes that follow it.
        //
        // Both this and the wheel below wait for the limb's own word on
        // whether it can carry the intent at all. A Boundary computer whose
        // person lets this helper watch only refuses every keystroke, and an
        // agent told SCREEN_CHANGED there would read the screen and be
        // refused again, never learning that only the person can fix it.
        // Dispatch refuses an unsupported intent first, in the limb's words,
        // as it does for a click.
        let supported = !matches!(
            limb.limb().supports(kind.name()),
            limb_core::limb::Support::Unsupported { .. }
        );
        if supported && kind.is_text_bearing() {
            if let Some(refused) = self.source.typing_fence(limb.id()) {
                return Err(ToolError::new(refused.code, refused.why));
            }
        }

        // The wheel, asked for and waited for here rather than demanded of the
        // agent beforehand. The clock is read again after it, because the
        // wait can be long and the dispatch below counts idle time from it.
        if supported {
            self.ensure_wheel(limb, &kind, reason).await?;
        }
        let now = clock::lease_now();

        let fence = self.fence_for(limb, &kind, generation)?;
        // Kept for the sentence that names what went and what did not, if the
        // far side refuses part of it.
        let asked_text = match &kind {
            IntentKind::Type { text, .. } => Some(text.clone()),
            _ => None,
        };
        // Anything a previous action left on the channel is carried, and any
        // refusal it earned is cleared, so what is read back after this
        // dispatch belongs to this action alone.
        self.settle_input(limb).await;
        let intent = AgentIntent {
            id: limb.mint(),
            grant: self.grant_id.clone(),
            // How long the plane waits for a NATIVE answer, which is a
            // different question from how long a lowered plan takes and only
            // one intent answers it. `agent-plane` waits five seconds by
            // default, which is right for an intent whose answer is a driver
            // saying yes or no and wrong for a `run` the caller gave sixty
            // seconds to: without this, a command that finished in fifty
            // settles as a timeout for an answer that arrived. The slack is
            // the round trip over the socket, and the command's own timeout is
            // still the thing that ends the command (`05 §4.1`).
            deadline: answer_window(&kind),
            fence,
            kind,
        };
        let id = intent.id.0;
        let name = intent.kind.name().to_string();

        self.note_inflight(limb.id().as_str(), id, true);
        let _ = self.watch.send(WatchEvent::IntentStarted {
            limb_id: limb.id().to_string(),
            intent: id,
            kind: name.clone(),
            at: clock::unix_millis(),
        });

        let settlement = limb.dispatch(&self.grant(), intent, now).await;
        // The dispatch settles once the commands are on the channel. The far
        // side has the last word on each of them, so wait for it before
        // saying delivered.
        let far_side = self.settle_input(limb).await;

        self.note_inflight(limb.id().as_str(), id, false);
        let _ = self.watch.send(WatchEvent::Settled {
            limb_id: limb.id().to_string(),
            intent: id,
            kind: name,
            outcome: match far_side {
                Some(_) => "refused".to_string(),
                None => outcome_word(&settlement.outcome).to_string(),
            },
            code: match &far_side {
                Some(refused) => Some(refused.code.clone()),
                None => settlement.reason.map(|r| r.as_str().to_string()),
            },
            progress: format!("{:?}", settlement.progress),
            lost_state: settlement.gaps.lost_state() || far_side.is_some(),
            at: clock::unix_millis(),
        });
        match far_side {
            Some(refused) => Err(partly_refused(
                &refused,
                &settlement.progress,
                asked_text.as_deref(),
            )),
            None => Ok(settlement),
        }
    }

    /// [`SessionSource::settle_input`], off the async runtime, since it waits
    /// on the relay thread with a blocking condition variable.
    async fn settle_input(&self, limb: &AttachedLimb) -> Option<InputRefused> {
        let source = Arc::clone(&self.source);
        let id = limb.id().clone();
        tokio::task::spawn_blocking(move || source.settle_input(&id))
            .await
            .ok()
            .flatten()
    }

    /// Open a group and address its members together.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] from the first member that could not be opened. Nothing
    /// is left half open: a failure detaches whatever this call attached, so a
    /// retry is not fighting a partial group.
    pub fn group_open(
        &self,
        requests: &[OpenRequest],
    ) -> Result<(String, Vec<LimbCard>), ToolError> {
        if requests.is_empty() {
            return Err(ToolError::bad_request(
                "a group needs at least one machine; prefer the smallest group the task needs, because every member is a real connection",
            ));
        }
        let mut opened = Vec::new();
        let mut cards = Vec::new();
        for request in requests {
            match self.open(request) {
                Ok(card) => {
                    if let Ok(id) = LimbId::from_caller(&card.limb_id) {
                        opened.push(id);
                    }
                    cards.push(card);
                }
                Err(error) => {
                    for id in &opened {
                        let _ = self.close(id.as_str());
                    }
                    return Err(error);
                }
            }
        }
        let id = {
            let mut seq = lock(&self.group_seq);
            *seq += 1;
            format!("grp_{seq}")
        };
        lock(&self.groups).insert(id.clone(), opened);
        Ok((id, cards))
    }

    /// Open groups, or one group's members.
    pub fn group_list(&self, id: Option<&str>) -> Result<Vec<(String, Vec<LimbCard>)>, ToolError> {
        let groups = lock(&self.groups);
        let names: Vec<String> = match id {
            Some(id) => {
                if !groups.contains_key(id) {
                    return Err(ToolError::bad_request(format!("no group is open as {id}")));
                }
                vec![id.to_string()]
            }
            None => groups.keys().cloned().collect(),
        };
        Ok(names
            .into_iter()
            .map(|name| {
                let members = groups
                    .get(&name)
                    .map(|ids| {
                        ids.iter()
                            .filter_map(|id| self.registry.get(id))
                            .map(|limb| self.card(&limb))
                            .collect()
                    })
                    .unwrap_or_default();
                (name, members)
            })
            .collect())
    }

    /// Add members to an open group.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the group is not open, or from the open itself.
    pub fn group_grow(
        &self,
        id: &str,
        requests: &[OpenRequest],
    ) -> Result<Vec<LimbCard>, ToolError> {
        if !lock(&self.groups).contains_key(id) {
            return Err(ToolError::bad_request(format!("no group is open as {id}")));
        }
        let mut cards = Vec::new();
        for request in requests {
            let card = self.open(request)?;
            if let Ok(limb_id) = LimbId::from_caller(&card.limb_id) {
                if let Some(members) = lock(&self.groups).get_mut(id) {
                    members.push(limb_id);
                }
            }
            cards.push(card);
        }
        Ok(cards)
    }

    /// Close the n most recently added members.
    ///
    /// Fails rather than clamping if n is larger than the group holds, because
    /// a clamp turns "close three" into "close everything" silently.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the group is not open or n is too large.
    pub fn group_shrink(&self, id: &str, n: usize) -> Result<Vec<String>, ToolError> {
        let doomed = {
            let mut groups = lock(&self.groups);
            let members = groups
                .get_mut(id)
                .ok_or_else(|| ToolError::bad_request(format!("no group is open as {id}")))?;
            if n > members.len() {
                return Err(ToolError::bad_request(format!(
                    "group {id} holds {} member(s) and shrinking by {n} would close more than it has; this is refused rather than clamped",
                    members.len()
                )));
            }
            members.split_off(members.len() - n)
        };
        let mut closed = Vec::new();
        for member in doomed {
            self.close(member.as_str())?;
            closed.push(member.to_string());
        }
        Ok(closed)
    }

    /// Close every member and forget the group.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the group is not open.
    pub fn group_close(&self, id: &str) -> Result<Vec<String>, ToolError> {
        let members = lock(&self.groups)
            .remove(id)
            .ok_or_else(|| ToolError::bad_request(format!("no group is open as {id}")))?;
        let mut closed = Vec::new();
        for member in members {
            // A member that is already gone is not an error: closing a limb
            // that has gone away is an ordinary success, so a group close after
            // a disconnect does not fail halfway and leave the rest open.
            let _ = self.close(member.as_str());
            closed.push(member.to_string());
        }
        Ok(closed)
    }

    /// Every member of a group, in index order.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when the group is not open.
    pub fn group_members(&self, id: &str) -> Result<Vec<AttachedLimb>, ToolError> {
        let ids = lock(&self.groups)
            .get(id)
            .cloned()
            .ok_or_else(|| ToolError::bad_request(format!("no group is open as {id}")))?;
        Ok(ids
            .iter()
            .filter_map(|limb_id| self.registry.get(limb_id))
            .collect())
    }

    fn group_member(&self, group: &str, member: &str) -> Result<AttachedLimb, ToolError> {
        let members = self.group_members(group)?;
        if let Ok(index) = member.parse::<usize>() {
            return members.into_iter().nth(index).ok_or_else(|| {
                ToolError::bad_request(format!(
                    "group {group} has no member {index}; call dvv_group_list for the indices"
                ))
            });
        }
        members
            .into_iter()
            .find(|limb| limb.id().as_str() == member)
            .ok_or_else(|| {
                ToolError::bad_request(format!("{member} is not a member of group {group}"))
            })
    }

    /// The generation to fence an actuation at.
    ///
    /// An explicit one always wins, and a stale one is refused downstream,
    /// which is the whole mechanism. An absent one falls back to the last
    /// observation this adapter served, and to a refusal when there has been
    /// none, because the alternative is stamping the current generation onto a
    /// coordinate that came from a screen the agent has never seen.
    fn fence_for(
        &self,
        limb: &AttachedLimb,
        kind: &IntentKind,
        generation: Option<u32>,
    ) -> Result<Option<GeometryGeneration>, ToolError> {
        if !kind.is_grounded() {
            // A fence on an ungrounded intent would be compared and could go
            // stale for no reason: there is nothing about a keystroke that a
            // resize invalidates.
            return Ok(None);
        }
        if let Some(generation) = generation {
            return Ok(Some(generation_from(generation, limb)));
        }
        match lock(&self.observed_at).get(limb.id().as_str()).copied() {
            Some(seen) => Ok(Some(seen)),
            None => Err(ToolError::new(
                "UNFENCED",
                format!(
                    "this action carries a coordinate and nothing has been observed on {} yet, so there is no geometry generation the coordinate could have come from. Call dvv_screen or dvv_status first and send its geometry.generation back as generation",
                    limb.id()
                ),
            )),
        }
    }

    /// Discharge the release a lease change owes the limb, and tell the
    /// watchers.
    ///
    /// Every lease call in this file goes through here, so there is no path
    /// where a transition's obligation is dropped. `LeaseTransition` is
    /// `#[must_use]` for exactly that reason and this is where the `must` is
    /// satisfied.
    async fn honour(
        &self,
        limb: &AttachedLimb,
        transition: &agent_lease::LeaseTransition,
        now: agent_lease::LeaseInstant,
    ) -> Vec<String> {
        let sent = limb.honour(transition, now).await;
        let released: Vec<String> = sent.iter().map(command_name).collect();
        if transition.changed() || !released.is_empty() {
            let view = limb.lease_view(self.party_id());
            let _ = self.watch.send(WatchEvent::LeaseChanged {
                limb_id: limb.id().to_string(),
                phase: phase_name(view.phase),
                holder_kind: view.holder_kind.map(|k| format!("{k:?}").to_lowercase()),
                holder_label: view.holder_label.clone(),
                human_took_over: took_over(&view),
                queue_depth: view.queue_depth,
                released: released.clone(),
            });
        }
        released
    }

    fn control_report(
        &self,
        limb: &AttachedLimb,
        action: &str,
        outcome: &str,
        lease_id: Option<u64>,
        released: Vec<String>,
        shared: Option<serde_json::Value>,
    ) -> ControlReport {
        let view = limb.lease_view(self.party_id());
        let who = Who::read(&view, shared.as_ref());
        ControlReport {
            limb_id: limb.id().to_string(),
            action: action.to_string(),
            outcome: outcome.to_string(),
            lease_id,
            held: who.held,
            control_yield: (!who.held).then(|| ControlYield {
                limb_id: limb.id().to_string(),
                reason: if who.person {
                    "human_takeover".to_string()
                } else if who.label.is_some() {
                    "held_by_another_agent".to_string()
                } else {
                    phase_name(view.phase)
                },
                by_label: who.label.clone(),
                human_took_over: who.person,
                interrupted: self
                    .inflight_ids(limb.id().as_str())
                    .iter()
                    .map(|id| format!("intent {id}"))
                    .collect(),
                advice: who.advice(),
            }),
            view,
            released,
            shared,
        }
    }

    fn lease_block(&self, limb: &AttachedLimb) -> LeaseBlock {
        let view = limb.lease_view(self.party_id());
        let shared = self
            .source
            .shared_lease(limb.id(), LeaseAsk::Status)
            .and_then(Result::ok);
        let who = Who::read(&view, shared.as_ref());
        LeaseBlock {
            held: who.held,
            phase: shared
                .as_ref()
                .and_then(|s| s["phase"].as_str().map(str::to_string))
                .unwrap_or_else(|| phase_name(view.phase)),
            holder_kind: who.kind.clone(),
            holder_label: who.label.clone(),
            queue_depth: shared
                .as_ref()
                .and_then(|s| s["queue"].as_array().map(Vec::len))
                .unwrap_or(view.queue_depth),
            queue_position: shared
                .as_ref()
                .map(|s| s["yourPosition"].as_u64().map(|p| p as usize))
                .unwrap_or(view.queue_position),
            human_took_over: who.person,
            holder: shared
                .as_ref()
                .map(|s| s["holder"].clone())
                .filter(|h| !h.is_null()),
            queue: shared
                .as_ref()
                .and_then(|s| s["queue"].as_array().cloned())
                .unwrap_or_default(),
            changes_in_ms: shared.as_ref().and_then(|s| s["changesInMs"].as_u64()),
            advice: (!who.held).then(|| who.advice()),
            answer: shared
                .as_ref()
                .and_then(|s| s["answer"].as_str().map(str::to_string)),
            why: shared
                .as_ref()
                .and_then(|s| s["why"].as_str().map(str::to_string)),
        }
    }

    /// The same request with a machine's label turned into its id.
    ///
    /// People name a machine by what they called it, "open MSI", and an agent
    /// passes that on. The id is what the shell looks up, so a `hostId` that
    /// is no id but is exactly one machine's label (ignoring case) is taken to
    /// mean that machine. Two machines with the label is a refusal naming
    /// both, rather than a guess. `None` when there is nothing to resolve.
    ///
    /// A machine that is open and not saved, as a Boundary support session
    /// is, is listed under the application's session id and labelled with its
    /// address. The application opens and attaches only saved machines by
    /// id, so such a machine is asked for by its address. Asked for by its
    /// session id, it was refused as "no saved machine is called" that id,
    /// which the caller may never have typed.
    fn by_label(&self, request: &OpenRequest) -> Result<Option<OpenRequest>, ToolError> {
        let Some(name) = request.host_id.as_deref() else {
            return Ok(None);
        };
        let hosts = self.source.hosts()?;
        if let Some(host) = hosts.iter().find(|host| host.host_id == name) {
            return Ok(by_address(host, request));
        }
        let named: Vec<&HostRecord> = hosts
            .iter()
            .filter(|host| host.label.eq_ignore_ascii_case(name))
            .collect();
        match named.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(by_address(one, request).unwrap_or_else(|| {
                OpenRequest {
                    host_id: Some(one.host_id.clone()),
                    ..request.clone()
                }
            }))),
            many => Err(ToolError::bad_request(format!(
                "{} saved machines are called {name}: {}. Open one by its hostId",
                many.len(),
                many.iter()
                    .map(|host| format!("{} ({})", host.host_id, host.address))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// Which host an open is aimed at, as the GRANT spells hosts.
    ///
    /// `Plane::local` scopes a grant to the addresses the source publishes, so
    /// this has to answer an address and not an id. A `hostId` is resolved
    /// through the source's own library, which is the same lookup the shell
    /// makes, so the two cannot disagree about which machine an id names.
    ///
    /// # Errors
    ///
    /// A [`ToolError`] when neither a host id nor an address was given, or when
    /// the id names nothing.
    fn host_for(&self, request: &OpenRequest) -> Result<String, ToolError> {
        if let Some(address) = &request.address {
            return Ok(address.clone());
        }
        let host_id = request.host_id.as_deref().ok_or_else(|| {
            ToolError::bad_request(
                "dvv_open needs a hostId from dvv_hosts, or an address with a protocol",
            )
        })?;
        self.source
            .hosts()?
            .into_iter()
            .find(|host| host.host_id == host_id)
            .map(|host| host.address)
            .ok_or_else(|| {
                ToolError::bad_request(format!(
                    "no saved machine is called {host_id}. Open a machine by the hostId dvv_hosts lists, a session that is open already by the connection id dvv_connections lists (lmb_...), or an address with a protocol"
                ))
            })
    }

    fn require(&self, capability: Capability, operation: &str) -> Result<(), ToolError> {
        if self
            .grant()
            .allows_all(limb_core::capability::CapabilitySet::of(&[capability]))
        {
            return Ok(());
        }
        Err(ToolError::new(
            codes::POLICY_DENIED,
            format!(
                "{operation} needs {capability} and grant {} does not carry it; a grant's capabilities are fixed when a person approves it, so tell the user which one is missing rather than retrying",
                self.grant_id
            ),
        ))
    }

    /// How big this limb is, in the unit its grounding names.
    ///
    /// `agent-plane` has no size accessor: the framebuffer size lives on the
    /// private lowering context, where it is used to reject a coordinate
    /// outside it, and adding a second copy inside that crate would be a second
    /// answer to the same question. So this crate remembers the number it
    /// handed to `Attach`, which is the same number by construction because
    /// this crate built the `Attach`.
    ///
    /// A limb attached by some other path reports zeroes, and a zero size is
    /// visibly wrong rather than plausibly wrong, which is the right way for
    /// this to fail.
    fn size_of(&self, limb: &AttachedLimb) -> (u16, u16) {
        lock(&self.sizes)
            .get(limb.id().as_str())
            .copied()
            .unwrap_or((0, 0))
    }

    fn inflight_ids(&self, limb: &str) -> Vec<u64> {
        lock(&self.inflight)
            .get(limb)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default()
    }

    fn note_inflight(&self, limb: &str, intent: u64, running: bool) {
        let mut table = lock(&self.inflight);
        let entry = table.entry(limb.to_string()).or_default();
        if running {
            entry.insert(intent);
        } else {
            entry.remove(&intent);
        }
    }
}

/// A generation a caller sent back, rebuilt.
///
/// `GeometryGeneration` has no constructor from a raw number, deliberately: it
/// exists to be compared and the comparison lives in one place. What a caller
/// quotes back is therefore matched against the limb's current value here, and
/// anything that is not the current one is passed through as the limb's own
/// `FIRST`, which the fence then rejects as stale. That is the honest shape: a
/// number this build cannot rebuild cannot be admitted, and it must be refused
/// rather than silently treated as current.
/// The error an action ends with when the far side refused part of it, with
/// exactly what went and what did not.
///
/// For typed text the count is in characters and the two halves are quoted,
/// because the repair is to look at the screen and type the rest, and an agent
/// can only do that if it is told where the rest begins. Held back presses are
/// always the tail (see [`InputRefused::presses_refused`]), so the characters
/// that went are the first ones.
fn partly_refused(
    refused: &InputRefused,
    progress: &limb_core::observation::Progress,
    asked: Option<&str>,
) -> ToolError {
    use limb_core::observation::Progress;
    let why = refused.why.trim_end_matches('.');
    let message = match (asked, progress) {
        (Some(text), Progress::CodePoints(queued)) => {
            let total = text.chars().count();
            let went = (*queued as usize)
                .saturating_sub(refused.presses_refused as usize)
                .min(total);
            let typed: String = text.chars().take(went).collect();
            let rest: String = text.chars().skip(went).collect();
            if went == 0 {
                format!("nothing was typed: {why}. Not typed: {rest:?}")
            } else {
                let why = cause_only(why);
                format!(
                    "typed {went} of {total} characters, then the rest was refused: {why}. Typed: {typed:?}. Not typed: {rest:?}. Take one screenshot (dvv_screen, or dvv screen in a shell) and check what has focus, then type only the text that was not typed, {rest:?}. Repeating the whole call would type {typed:?} a second time"
                )
            }
        }
        _ if refused.presses_refused > 0 => format!(
            "{} key press(es) in this action did not reach the machine: {why}",
            refused.presses_refused
        ),
        _ => format!("part of this action did not reach the machine: {why}"),
    };
    ToolError::new(refused.code.clone(), message)
}

/// The far side's reason for a refusal, without what it says to do next.
///
/// A refusal that stops typing partway was written for one that stopped all
/// of it: the typing fence says "Nothing was typed" and "send the same call
/// again". Quoted whole after "typed 3 of 10 characters", an agent that did
/// as it said typed the first three twice. So the sentences from the first
/// that says nothing went, or to send the call again, are left out.
fn cause_only(why: &str) -> &str {
    let mut end = why.len();
    let mut start = 0;
    for (at, _) in why.match_indices(". ") {
        let sentence = &why[start..at];
        if says_resend(sentence) {
            end = start;
            break;
        }
        start = at + 2;
    }
    if end == why.len() && says_resend(&why[start..]) {
        end = start;
    }
    why[..end].trim_end_matches([' ', '.'])
}

fn says_resend(sentence: &str) -> bool {
    let sentence = sentence.to_ascii_lowercase();
    sentence.contains("nothing was typed") || sentence.contains("same call again")
}

fn generation_from(quoted: u32, limb: &AttachedLimb) -> GeometryGeneration {
    let current = limb.generation();
    if current.get() == quoted {
        current
    } else {
        GeometryGeneration::FIRST
    }
}

fn grounding_name(grounding: Grounding) -> &'static str {
    match grounding {
        Grounding::Pixels => "pixels",
        Grounding::Cells => "cells",
        Grounding::None => "none",
    }
}

fn phase_name(phase: agent_lease::LeasePhase) -> String {
    format!("{phase:?}")
        .chars()
        .flat_map(|c| {
            if c.is_ascii_uppercase() {
                vec!['-', c.to_ascii_lowercase()]
            } else {
                vec![c]
            }
        })
        .collect::<String>()
        .trim_start_matches('-')
        .to_string()
}

/// Does this intent drive the pointer or the keyboard of the screen a person
/// may be at, and so need the lease the application shares with them?
fn uses_the_screen(kind: &IntentKind) -> bool {
    matches!(
        kind,
        IntentKind::Type { .. }
            | IntentKind::Press { .. }
            | IntentKind::Scancode { .. }
            | IntentKind::Move { .. }
            | IntentKind::Click { .. }
            | IntentKind::Drag { .. }
            | IntentKind::Scroll { .. }
    )
}

/// Who has the wheel, read from the application's shared lease when there is
/// one and from this process's own when there is not.
struct Who {
    held: bool,
    person: bool,
    kind: Option<String>,
    label: Option<String>,
}

impl Who {
    fn read(view: &LeaseView, shared: Option<&serde_json::Value>) -> Who {
        let Some(shared) = shared else {
            return Who {
                held: view.you_hold,
                person: took_over(view),
                kind: view.holder_kind.map(|k| format!("{k:?}").to_lowercase()),
                label: view.holder_label.clone(),
            };
        };
        let held = shared["youHold"].as_bool() == Some(true)
            && shared["dispatching"].as_bool() != Some(false);
        // A person taking over is who has it from the moment they act.
        let preempting = &shared["preempting"];
        let holder = if preempting["kind"].as_str() == Some("human") {
            preempting
        } else {
            &shared["holder"]
        };
        Who {
            held,
            person: !held && shared["personHolds"].as_bool() == Some(true),
            kind: holder["kind"].as_str().map(str::to_string),
            label: holder["label"].as_str().map(str::to_string),
        }
    }

    fn advice(&self) -> &'static str {
        if self.held {
            "This attachment holds the wheel."
        } else if self.person {
            "A person is using this machine in DeskVNCViewer. Do not act on it while they are. dvv_control with action acquire (give a reason) asks them and waits: they can let you in at once, say not now, or mute requests, and if they say nothing you get it 20 seconds after their last input. If they said not now or muted requests, do other work and ask again after the time you were told. Tell the user only if the person keeps using it."
        } else if self.label.is_some() {
            "Another agent holds this machine. Call dvv_control with action acquire: it waits in the queue, and the wheel passes to you if that agent sends no input for 8 seconds after you ask."
        } else {
            "Nobody holds the wheel. Actions ask for it themselves, and dvv_control with action acquire takes it explicitly."
        }
    }
}

/// Did a PERSON take this machine, by this process's own lease?
///
/// True only when somebody else holds the wheel AND that somebody is person
/// shaped. Only the fallback for a source with no shared lease; see [`Who`].
fn took_over(view: &LeaseView) -> bool {
    !view.you_hold
        && view
            .holder_kind
            .map(agent_lease::HolderKind::is_person)
            .unwrap_or(false)
}

fn outcome_name(outcome: &LeaseOutcome) -> &'static str {
    match outcome {
        LeaseOutcome::Unchanged => "unchanged",
        LeaseOutcome::Granted { .. } => "granted",
        LeaseOutcome::Renewed { .. } => "renewed",
        LeaseOutcome::Queued { .. } => "queued",
        LeaseOutcome::PreemptionStarted { .. } => "preemption-started",
        LeaseOutcome::WaitCancelled => "wait-cancelled",
        LeaseOutcome::PreemptionAbandoned => "preemption-abandoned",
        LeaseOutcome::Unheld => "unheld",
        LeaseOutcome::HandoverComplete { .. } => "handover-complete",
    }
}

/// The settlement's outcome as one word an agent matches on.
pub fn outcome_word(outcome: &limb_core::observation::Outcome) -> &'static str {
    use limb_core::observation::Outcome;
    match outcome {
        Outcome::Done {
            delivered: true, ..
        } => "delivered",
        Outcome::Done { .. } => "partial",
        Outcome::TimedOut { .. } => "timed-out",
        Outcome::Superseded { .. } => "superseded",
        Outcome::Cancelled => "cancelled",
        Outcome::Refused { .. } => "refused",
        Outcome::LinkLost { .. } => "link-lost",
        // `Outcome` is `#[non_exhaustive]`. An outcome added by a later build
        // is reported as unknown rather than as one of the eight, because
        // mapping it onto the nearest is how an agent gets told a link loss was
        // a success.
        _ => "unknown",
    }
}

/// `SessionState` as JSON, through its own serde representation.
///
/// Not re-encoded by hand. That representation is a contract with
/// `ui/src/lib/types.ts` and a second encoder here would be a second answer to
/// what state a limb is in.
pub fn state_json(state: &SessionState) -> serde_json::Value {
    serde_json::to_value(state).unwrap_or_else(|_| serde_json::json!({ "state": "idle" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue 146: the steer away told agents to read "with no region", but a
    /// dvv_screen with no form is a full frame. The words must name the
    /// parameter and the value that read only what changed.
    #[test]
    fn the_desktop_steer_away_names_the_damage_crop_form() {
        use limb_core::limb::Limb;
        let card = RemoteLimb::new(ProtocolKind::Rdp, true).describe();
        let steer = card
            .steer_away
            .expect("a desktop with a mirror steers away");
        assert!(
            steer.contains("form \"damage-crop\""),
            "the guidance names the real parameter: {steer}"
        );
        assert!(!steer.contains("no region"), "{steer}");
    }

    /// Refused before anything is spawned: the environment first, then a
    /// person turning AI agents off in the app (issue #72).
    #[test]
    fn a_refusal_is_decided_before_anything_is_spawned() {
        assert_eq!(start_refused(false, false), None);
        assert_eq!(start_refused(true, false), Some(StartOutcome::NoStartEnv));
        assert_eq!(start_refused(false, true), Some(StartOutcome::AgentsOff));
        assert_eq!(start_refused(true, true), Some(StartOutcome::NoStartEnv));
    }

    /// The typing fence's sentences, cut to the reason when part of a type
    /// went. Both are what `limb-core` really says, so a change to its words
    /// that would bring "send the same call again" back fails here.
    #[test]
    fn a_partial_type_quotes_the_cause_and_not_the_resend() {
        let mut fence = limb_core::fence::ContentFence::new();
        let seen = fence.current();
        let _ = fence.painted(1920 * 1080, 1920 * 1080);
        let stale = fence.admit(Some(seen)).unwrap_err().to_string();
        assert_eq!(
            cause_only(&stale),
            format!(
                "the screen changed materially since this attachment last read it: it read content generation {} and the connection is now at {}",
                seen.get(),
                fence.current().get()
            )
        );
        let blind = fence.admit(None).unwrap_err().to_string();
        assert!(cause_only(&blind).starts_with("this attachment has never read this screen"));
        assert!(!cause_only(&blind).contains("Nothing was typed"));
        assert_eq!(cause_only("the session ended."), "the session ended");
    }

    /// A terminal limb asked for its screen used to be told to open the
    /// machine again with perceive set, which a terminal can never satisfy.
    #[test]
    fn a_terminal_limb_refuses_a_screen_read_in_terminal_words() {
        use limb_core::intent::IntentName;
        use limb_core::limb::{Limb as _, Support};
        let shell = RemoteLimb::new(ProtocolKind::Ssh, false);
        for intent in [IntentName::ReadScreen, IntentName::Capture] {
            let Support::Unsupported { because } = shell.supports(intent) else {
                panic!("a terminal has no screen to read");
            };
            assert!(because.contains("terminal connection"), "{because}");
            assert!(because.contains("dvv_run"), "{because}");
            assert!(!because.contains("perceive"), "{because}");
            assert!(!because.contains("framebuffer mirror"), "{because}");
        }
        // A desktop without a mirror keeps the advice that does work there.
        let desk = RemoteLimb::new(ProtocolKind::Vnc, false);
        let Support::Unsupported { because } = desk.supports(IntentName::ReadScreen) else {
            panic!("no mirror, no pixels");
        };
        assert!(because.contains("perceive"), "{because}");
    }

    /// A Boundary computer that never said what it allows with its
    /// clipboard (a DeskVNC Support from before clipboard over Boundary)
    /// carries none, so its card offers none and a set or get is refused
    /// rather than told it worked.
    #[test]
    fn a_boundary_limb_offers_no_clipboard_it_cannot_carry() {
        use limb_core::intent::IntentName;
        use limb_core::limb::{Limb as _, Support};
        for mirror in [false, true] {
            let boundary = RemoteLimb::new(ProtocolKind::Boundary, mirror);
            let offered = boundary.capabilities();
            assert!(!offered.contains(&Capability::ClipboardRead));
            assert!(!offered.contains(&Capability::ClipboardWrite));
            // What it does carry stays on the card.
            assert!(offered.contains(&Capability::Exec));
            assert!(offered.contains(&Capability::Control));
            for intent in [IntentName::ClipboardGet, IntentName::ClipboardSet] {
                let Support::Unsupported { because } = boundary.supports(intent) else {
                    panic!("a Boundary limb has no clipboard");
                };
                assert!(because.contains("Boundary"), "{because}");
            }
        }
        // VNC carries one, and keeps offering it.
        let vnc = RemoteLimb::new(ProtocolKind::Vnc, true);
        assert!(vnc.capabilities().contains(&Capability::ClipboardRead));
        assert!(matches!(
            vnc.supports(IntentName::ClipboardSet),
            Support::Lowered
        ));
    }

    /// The card follows what the computer allows: clipboard.write while
    /// the helper has control, clipboard.read while the person lets the
    /// helper see what they copy, each on its own, and both gone again when
    /// a status read comes back without them.
    #[test]
    fn a_boundary_limb_offers_its_clipboard_only_while_the_computer_allows_it() {
        use limb_core::intent::IntentName;
        use limb_core::limb::{Limb as _, Support};
        let session = "boundary-clipboard-rights-test";
        let limb = RemoteLimb::new(ProtocolKind::Boundary, true).for_session(session);
        let offers = |limb: &RemoteLimb| {
            let caps = limb.capabilities();
            (
                caps.contains(&Capability::ClipboardWrite),
                caps.contains(&Capability::ClipboardRead),
            )
        };
        let lowered = |limb: &RemoteLimb, intent| matches!(limb.supports(intent), Support::Lowered);

        // Attached before the computer said anything: nothing offered.
        note_rights(session, &serde_json::json!({ "clipboard": null }));
        assert_eq!(offers(&limb), (false, false));

        // Control given, reading not ticked.
        note_rights(
            session,
            &serde_json::json!({ "clipboard": { "write": true, "read": false } }),
        );
        assert_eq!(offers(&limb), (true, false));
        assert!(lowered(&limb, IntentName::ClipboardSet));
        let Support::Unsupported { because } = limb.supports(IntentName::ClipboardGet) else {
            panic!("reading was not allowed");
        };
        assert!(because.contains("see what they copy"), "{because}");

        // The person ticks reading too.
        note_rights(
            session,
            &serde_json::json!({ "clipboard": { "write": true, "read": true } }),
        );
        assert_eq!(offers(&limb), (true, true));
        assert!(lowered(&limb, IntentName::ClipboardGet));
        assert!(limb.capabilities().contains(&Capability::Capture));
        assert!(limb.capabilities().contains(&Capability::Exec));

        // Control taken back, reading kept.
        note_rights(
            session,
            &serde_json::json!({ "clipboard": { "write": false, "read": true } }),
        );
        assert_eq!(offers(&limb), (false, true));
        let Support::Unsupported { because } = limb.supports(IntentName::ClipboardSet) else {
            panic!("control was taken back");
        };
        assert!(because.contains("control"), "{because}");

        // A record with no clipboard field at all (an older DeskVNCViewer)
        // takes both away again.
        note_rights(session, &serde_json::json!({ "state": "connected" }));
        assert_eq!(offers(&limb), (false, false));

        // Rights for one session never reach a limb on another.
        note_rights(
            session,
            &serde_json::json!({ "clipboard": { "write": true, "read": true } }),
        );
        let other = RemoteLimb::new(ProtocolKind::Boundary, false).for_session("another-session");
        assert_eq!(offers(&other), (false, false));
        note_rights(session, &serde_json::json!({}));
    }

    /// The card follows control the way it follows the clipboard: a status
    /// read saying the person lets this helper only watch takes `control`
    /// off the card and refuses input with the reason, and one saying
    /// control was given puts it back. A record without the field (a shell
    /// older than this dvv) leaves control offered, as before.
    #[test]
    fn a_boundary_limb_offers_control_only_while_the_person_gives_it() {
        use limb_core::intent::IntentName;
        use limb_core::limb::{Limb as _, Support};
        let session = "boundary-control-rights-test";
        for mirror in [false, true] {
            let limb = RemoteLimb::new(ProtocolKind::Boundary, mirror).for_session(session);
            let controls = |limb: &RemoteLimb| limb.capabilities().contains(&Capability::Control);

            note_rights(session, &serde_json::json!({ "state": "connected" }));
            assert!(controls(&limb), "a shell that never says leaves control on");

            note_rights(
                session,
                &serde_json::json!({ "control": false, "clipboard": { "write": false, "read": true } }),
            );
            assert!(!controls(&limb), "view only takes control off the card");
            assert!(limb.capabilities().contains(&Capability::View));
            assert!(limb.capabilities().contains(&Capability::ClipboardRead));
            assert_eq!(limb.capabilities().contains(&Capability::Capture), mirror);
            for intent in [
                IntentName::Click,
                IntentName::Type,
                IntentName::Press,
                IntentName::Scroll,
                IntentName::Move,
                IntentName::Drag,
            ] {
                let Support::Unsupported { because } = limb.supports(intent) else {
                    panic!("{intent:?} reached a computer that lets the helper only watch");
                };
                assert!(because.contains("watch only"), "{because}");
            }

            note_rights(
                session,
                &serde_json::json!({ "control": true, "clipboard": { "write": true, "read": true } }),
            );
            assert!(controls(&limb), "control given puts it back");
            assert!(matches!(limb.supports(IntentName::Click), Support::Lowered));
            assert!(matches!(limb.supports(IntentName::Type), Support::Lowered));

            // Watching one session never takes control from another.
            note_rights(session, &serde_json::json!({ "control": false }));
            let other =
                RemoteLimb::new(ProtocolKind::Boundary, mirror).for_session("another-control");
            assert!(controls(&other));
            // Another protocol is never affected by a Boundary record.
            let vnc = RemoteLimb::new(ProtocolKind::Vnc, mirror).for_session(session);
            assert!(controls(&vnc));
            note_rights(session, &serde_json::json!({}));
        }
    }

    /// The ledger's whole contract, without a socket: a refused press trips
    /// it, later presses are counted as held back, a settle hands back the
    /// first refusal and the count, and the next action starts clean.
    #[test]
    fn a_refused_press_is_counted_with_everything_held_back_after_it() {
        let (sender, _receiver) = tokio::sync::mpsc::channel::<ClientCommand>(8);
        let ledger = RelayLedger::watching(&sender);
        let refusal = ToolError::new(codes::SCREEN_CHANGED, "the screen changed");

        for press in 0..5 {
            ledger.took();
            if ledger.tripped() {
                ledger.press_held_back();
            } else if press == 2 {
                ledger.refused(&refusal, true);
            }
            ledger.finished();
        }

        let settled = ledger
            .settle(std::time::Duration::from_secs(1))
            .expect("a refusal was recorded");
        assert_eq!(settled.code, codes::SCREEN_CHANGED);
        assert_eq!(
            settled.presses_refused, 3,
            "the refused press and the two after it"
        );
        assert!(!ledger.tripped(), "the next action starts clean");
        assert_eq!(ledger.settle(std::time::Duration::from_secs(1)), None);
    }

    /// The shell's own tag reaches the agent as itself. SCREEN_CHANGED read
    /// as BAD_REQUEST told an agent its arguments were wrong, and BACKPRESSURE
    /// read as BAD_REQUEST was never waited out.
    #[test]
    fn a_tag_the_shell_names_is_passed_through() {
        let error = |tag: &str| serde_json::json!({ "code": -32000, "message": "m", "data": { "code": tag } });
        assert_eq!(
            from_rpc_error(&error("SCREEN_CHANGED")).code,
            codes::SCREEN_CHANGED
        );
        assert_eq!(from_rpc_error(&error("BACKPRESSURE")).code, "BACKPRESSURE");
        assert_eq!(
            from_rpc_error(&error("NOT_ATTACHED")).code,
            codes::LIMB_GONE
        );
        assert_eq!(
            from_rpc_error(&error("NO_SUCH_MACHINE")).code,
            codes::BAD_REQUEST
        );
        assert_eq!(
            from_rpc_error(&serde_json::json!({ "code": -32601, "message": "m" })).code,
            codes::NOT_IMPLEMENTED
        );
    }

    /// A settle does not report until what is queued has been carried.
    #[test]
    fn a_settle_waits_for_the_queue_to_drain() {
        let (sender, mut receiver) = tokio::sync::mpsc::channel::<ClientCommand>(8);
        let ledger = RelayLedger::watching(&sender);
        sender
            .try_send(ClientCommand::ReleaseAllKeys)
            .expect("room in the channel");

        let carrier = Arc::clone(&ledger);
        let relay = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            receiver.try_recv().expect("the queued command");
            carrier.took();
            carrier.refused(&ToolError::new("BACKPRESSURE", "full"), false);
            carrier.finished();
        });
        let settled = ledger.settle(std::time::Duration::from_secs(5));
        relay.join().expect("the relay thread");
        assert_eq!(
            settled.map(|refused| refused.code),
            Some("BACKPRESSURE".to_string()),
            "a settle that returned before the queue drained would have missed this"
        );
    }
}
