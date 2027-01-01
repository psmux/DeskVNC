use crate::pace::Pace;
use crate::{
    ClipboardRights, Desktop, DesktopKind, Frame, HostDisplays, HostNotice, Input, InputTrouble,
    InputUnavailable, Invitation, audio,
    screen::{self, Rect},
    tools,
    video::{self, Update, VideoEncoder, VideoEncoders, VideoUnit},
    wire::{self, Message, Screens},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::{
    Endpoint, RelayMode,
    endpoint::{Connection, presets},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

pub enum Approval {
    Deny,
    View,
    Control,
}
pub enum Event {
    Status(String),
    Invitation(String),
    /// On the host's side: a helper asks to be let in. `tools` is whether
    /// the helper can send commands and file requests. To allow them, call
    /// [`Session::set_tools`] before answering. If the helper leaves, or a
    /// minute passes with no answer, the question is withdrawn: `answer`
    /// closes, so take the prompt down once `answer.is_closed()`. Only one
    /// is ever open at a time; another helper who knocks meanwhile is told
    /// someone else is already asking.
    Approval {
        name: String,
        peer: String,
        tools: bool,
        /// The helper can carry clipboard text. To let it see what the
        /// person copies, call [`Session::set_clipboard_read`] before
        /// answering. Putting text on the person's clipboard follows control
        /// and needs no question of its own.
        clipboard: bool,
        answer: oneshot::Sender<Approval>,
    },
    Connected {
        peer: String,
        control: bool,
        /// On the helper's side: what the computer calls itself, from a host
        /// that says. `None` from an older host, and on the host's side.
        computer: Option<String>,
    },
    Control(bool),
    /// On the helper's side: the person changed whether commands and files
    /// are allowed.
    Tools(bool),
    /// On the helper's side: what the host lets this helper do with the
    /// person's clipboard. Sent after it is let in, only by a host that
    /// serves clipboard, and again whenever either right changes.
    ClipboardRights(ClipboardRights),
    /// On the helper's side: text the person copied.
    ClipboardText(String),
    /// On the helper's side, for one that said [`Abilities::notices`]: what
    /// the host said about the session, such as why input is not reaching
    /// the computer. [`HostNotice::text`] is what to show, and `None` there
    /// means take down what was shown.
    Notice(HostNotice),
    /// On the helper's side, for one that said [`Abilities::displays`]: the
    /// computer's displays and the one shown, when they are first known,
    /// whenever they change, and after every [`Session::show_display`].
    Displays(HostDisplays),
    /// On the host's side: one line for each command or file request the
    /// helper ran, and for each clipboard text that went either way (its
    /// length, never the text), so the person can see what was done.
    Activity(String),
    /// On the helper's side: the person helped chose to let this helper in
    /// any time. `machine` is the ID to save and connect to later.
    Paired {
        machine: String,
        name: String,
    },
    Finished(Result<()>),
}
/// Observed selected transport. This does not infer a NAT type or failure cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Direct,
    Relay,
    Unknown,
}
#[derive(Clone, Debug, Default)]
pub struct Connectivity {
    pub route: Option<Route>,
    pub rtt: Option<Duration>,
    pub warning: Option<String>,
    /// The other side's ID, once connected.
    pub remote: Option<iroh::EndpointId>,
    /// The address the other side is reached at while the route is direct.
    pub direct_addr: Option<std::net::SocketAddr>,
}
#[derive(Clone)]
pub struct HostOptions {
    /// Whether relays may carry the encrypted QUIC packets when no direct
    /// path works. Off means no relay and no address directory either: the
    /// endpoint neither publishes its address nor looks anybody up, and only
    /// addresses it was handed are dialled. Never use relays sets it off.
    pub relay: bool,
    pub relay_url: Option<String>,
    /// Restrict the host to an existing routed interface, with no public fallback.
    pub bind_ip: Option<std::net::IpAddr>,
}
impl Default for HostOptions {
    fn default() -> Self {
        Self {
            relay: true,
            relay_url: None,
            bind_ip: None,
        }
    }
}
#[derive(Clone, Copy)]
struct Permission {
    allowed: bool,
    generation: u64,
}
pub struct Session {
    pub events: mpsc::Receiver<Event>,
    pub frames: watch::Receiver<Option<Arc<Frame>>>,
    pub connectivity: watch::Receiver<Connectivity>,
    damage: Arc<Mutex<Damage>>,
    /// Bytes of screens received, for measuring.
    received: Arc<std::sync::atomic::AtomicU64>,
    input: mpsc::Sender<Input>,
    control: watch::Sender<Permission>,
    /// On the host's side, whether the person allows commands and files. On
    /// the helper's side, what the host last said about it.
    tools: watch::Sender<bool>,
    client: watch::Receiver<Option<tools::Client>>,
    pairing: mpsc::Sender<(String, String)>,
    /// Bumped to ask the host for the whole screen again.
    refresh: watch::Sender<u64>,
    /// On the helper's side, the display last asked for.
    display: watch::Sender<Option<u32>>,
    /// On the host's side, whether the person lets the helper see what they
    /// copy.
    clipboard_read: watch::Sender<bool>,
    /// On the helper's side, what the host last said about the clipboard.
    clipboard_rights: watch::Receiver<ClipboardRights>,
    /// On the helper's side, text for the person's clipboard.
    clipboard_out: mpsc::Sender<String>,
    /// Why the session ended, once it has with an error.
    ended: Ended,
    cancel: CancellationToken,
    /// Sound, on either side (`crate::audio`).
    audio: Arc<audio::Link>,
}
/// Why a session ended, kept where [`Session::input`] can say it.
type Ended = Arc<Mutex<Option<String>>>;
/// What [`Session::input`] says once the session is over and nothing said
/// why.
const ENDED: &str = "The session has ended";
/// What a helper whose own input piled up past the queue is told.
const INPUT_FULL: &str = "Input queue is full. Session stopped";
/// What a helper can do beyond drawing screens, said in its first message.
#[derive(Clone, Copy, Debug, Default)]
pub struct Abilities {
    /// Send commands and file requests (`crate::tools`).
    pub tools: bool,
    /// Take moving screens as H.264 through [`Session::updates`]. Only a
    /// caller that reads updates that way may say so: [`Session::screen`]
    /// has nowhere to put a picture of video.
    pub video: bool,
    /// With `video`, also take pictures of video that cover only part of the
    /// screen, or that are smaller than the part they cover and are to be
    /// stretched to fill it ([`VideoUnit::area`]). Only a caller that draws
    /// those may say so.
    pub video_area: bool,
    /// Carry clipboard text both ways: [`Session::send_clipboard`], and
    /// [`Event::ClipboardText`] and [`Event::ClipboardRights`]. Only a
    /// caller that reads those events may say so.
    pub clipboard: bool,
    /// Hear what the host says about the session as [`Event::Notice`], such
    /// as why input is not reaching the computer. A host that says nothing
    /// sends none.
    pub notices: bool,
    /// Hear which desktop the screen is on as [`HostNotice::Desktop`], such
    /// as a Windows UAC prompt. Only with `notices`.
    pub desktop: bool,
    /// Hear which displays an unattended computer has as
    /// [`Event::Displays`], and ask for one with [`Session::show_display`].
    /// A person who shares one screen chose it, so an invitation never
    /// offers others.
    pub displays: bool,
}
impl Abilities {
    /// The video codecs to name in the first message.
    pub(crate) fn codecs(&self) -> Vec<String> {
        match (self.video, self.video_area) {
            (true, true) => vec![wire::H264.into(), wire::H264_AREA.into()],
            (true, false) => vec![wire::H264.into()],
            (false, _) => Vec::new(),
        }
    }
}
/// Show a screen in the helper's window, with what changed: `None` when it is
/// a whole new picture.
fn show(
    frames: &watch::Sender<Option<Arc<Frame>>>,
    damage: &Mutex<Damage>,
    frame: Arc<Frame>,
    rects: Option<Vec<Rect>>,
) {
    let mut damage = damage.lock().unwrap_or_else(|e| e.into_inner());
    match rects {
        Some(rects) if !damage.whole => damage.rects.extend(rects),
        _ => {
            damage.whole = true;
            damage.rects.clear();
        }
    }
    frames.send_replace(Some(frame));
}
/// What changed on the helper's screen since it was last read.
#[derive(Default)]
struct Damage {
    whole: bool,
    rects: Vec<Rect>,
    /// Rectangles and video that came before the rectangles above, in order,
    /// when video came between them.
    earlier: Vec<Pending>,
}
enum Pending {
    Rects { whole: bool, rects: Vec<Rect> },
    Video(VideoUnit),
}
impl Damage {
    /// Close the rectangles gathered so far, so what comes next is drawn
    /// after them.
    fn seal(&mut self) {
        if self.whole || !self.rects.is_empty() {
            self.earlier.push(Pending::Rects {
                whole: std::mem::take(&mut self.whole),
                rects: std::mem::take(&mut self.rects),
            });
        }
    }
}
/// Hand a picture of video to the helper's window, after whatever came
/// before it.
fn show_video(frames: &watch::Sender<Option<Arc<Frame>>>, damage: &Mutex<Damage>, unit: VideoUnit) {
    let mut damage = damage.lock().unwrap_or_else(|e| e.into_inner());
    damage.seal();
    damage.earlier.push(Pending::Video(unit));
    // The screen itself has not changed, but whoever reads updates has to
    // wake for this.
    frames.send_modify(|_| {});
}
impl Session {
    /// The newest screen and the rectangles that changed since the last
    /// call, or `None` for the rectangles when all of it may have.
    pub fn screen(&mut self) -> Option<(Arc<Frame>, Option<Vec<Rect>>)> {
        let mut damage = self.damage.lock().unwrap_or_else(|e| e.into_inner());
        let frame = self.frames.borrow_and_update().clone()?;
        let mut taken = std::mem::take(&mut *damage);
        // Only a session that said it takes video gets any, so this is only
        // ever rectangles, and they are all drawn from the newest screen.
        for pending in taken.earlier.drain(..) {
            if let Pending::Rects { whole, rects } = pending {
                taken.whole |= whole;
                taken.rects.extend(rects);
            }
        }
        let rects = (!taken.whole && !taken.rects.is_empty()).then_some(taken.rects);
        Some((frame, rects))
    }
    /// Everything to draw since the last call, in order: changed parts of
    /// the screen and pictures of video. For a session opened with
    /// [`Abilities::video`]; without it this is [`Session::screen`] as a list.
    pub fn updates(&mut self) -> Vec<Update> {
        let mut damage = self.damage.lock().unwrap_or_else(|e| e.into_inner());
        let frame = self.frames.borrow_and_update().clone();
        damage.seal();
        std::mem::take(&mut damage.earlier)
            .into_iter()
            .filter_map(|pending| match pending {
                Pending::Video(unit) => Some(Update::Video(unit)),
                Pending::Rects { whole, rects } => frame.clone().map(|frame| Update::Screen {
                    frame,
                    rects: (!whole && !rects.is_empty()).then_some(rects),
                }),
            })
            .collect()
    }
    /// Ask the host for the whole screen again as rectangles, as when what
    /// this side holds went stale under video. Only a host that sends video
    /// is asked, since no other one lets it go stale.
    pub fn refresh(&self) {
        self.refresh.send_modify(|n| *n += 1);
    }
    /// Bytes of screens and video received so far, on the helper's side.
    pub fn received(&self) -> u64 {
        self.received.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub(crate) fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }
    /// On the host's side: allow or stop the helper's commands and file
    /// requests. It takes effect for the next request that arrives, and the
    /// helper is told.
    pub fn set_tools(&self, allowed: bool) {
        self.tools.send_replace(allowed);
    }
    /// On the host's side, whether commands and files are allowed now.
    pub fn tools_allowed(&self) -> bool {
        *self.tools.borrow()
    }
    /// On the host's side: let the helper see what the person copies, or
    /// stop it. Off unless the person turns it on. Call it before answering
    /// the approval, as with [`Session::set_tools`]; changed during the
    /// session, the helper is told and copies stop or start at once.
    pub fn set_clipboard_read(&self, allowed: bool) {
        self.clipboard_read.send_replace(allowed);
    }
    /// On the host's side, whether the helper sees what the person copies.
    pub fn clipboard_read_allowed(&self) -> bool {
        *self.clipboard_read.borrow()
    }
    /// On the helper's side: put text on the person's clipboard. Refused
    /// while the host does not take it (it takes it only while this helper
    /// has control, and only a host that serves clipboard does at all), and
    /// for text over [`crate::MAX_CLIPBOARD`] bytes. A refusal ends nothing.
    pub fn send_clipboard(&self, text: String) -> Result<()> {
        ensure!(
            self.clipboard_rights.borrow().write,
            "That computer does not take clipboard text from you right now. It takes it only while you have control"
        );
        wire::check_clipboard(&text)?;
        self.clipboard_out
            .try_send(text)
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    anyhow!("Still sending the last clipboard text. Try again in a moment")
                }
                mpsc::error::TrySendError::Closed(_) => anyhow!("The session has ended"),
            })
    }
    /// On the helper's side, what the host lets this helper do with the
    /// person's clipboard now. Nothing until it says so.
    pub fn clipboard_rights(&self) -> ClipboardRights {
        *self.clipboard_rights.borrow()
    }
    /// On the helper's side: how to send commands and file requests, once the
    /// host has let this helper in and said it serves them. `None` before
    /// that, after the session ends, and with a host too old to serve them.
    pub fn tools(&self) -> Option<tools::Client> {
        self.client.borrow().clone()
    }
    /// On the host's side, during a session: tell the helper it may connect
    /// any time to the unattended machine `machine`, named `name`. Saving the
    /// helper as trusted is the caller's job, in the same place it keeps the
    /// unattended access list.
    pub fn offer_pairing(&self, machine: String, name: String) -> Result<()> {
        self.pairing
            .try_send((machine, name))
            .map_err(|_| anyhow!("The session has ended"))
    }
    /// On the host's side: let the helper hear this computer, or stop it.
    /// On unless the person turns it off or, for an unattended helper, its
    /// permissions say no; sound goes only while the helper also listens,
    /// which it starts muted.
    pub fn set_sound_allowed(&self, allowed: bool) {
        self.audio.allowed.send_replace(allowed);
    }
    /// On the host's side, whether the person lets the helper hear sound.
    pub fn sound_allowed(&self) -> bool {
        *self.audio.allowed.borrow()
    }
    /// On the host's side, whether sound is going to the helper right now,
    /// for the person to see.
    pub fn sound_sending(&self) -> watch::Receiver<bool> {
        self.audio.sending.subscribe()
    }
    /// On the helper's side: show another of the computer's displays. Asked
    /// only of a computer that said which it has; [`Event::Displays`] says
    /// what came of it. Of several asked for at once the last counts.
    pub fn show_display(&self, id: u32) {
        self.display.send_replace(Some(id));
    }
    /// On the helper's side: listen to the computer's sound, or stop. While
    /// not listening the computer sends none and captures none. Packets go
    /// to the sink set with [`Session::set_audio_sink`], which should be set
    /// first.
    pub fn set_listening(&self, listen: bool) {
        self.audio.listen.send_replace(listen);
    }
    /// On the helper's side, what the computer said about sound: `None` for
    /// a computer that sends none, else whether the person there allows it.
    pub fn sound_offered(&self) -> watch::Receiver<Option<bool>> {
        self.audio.offered.subscribe()
    }
    /// On the helper's side: what plays the sound that arrives, or `None`.
    pub fn set_audio_sink(&self, sink: Option<Arc<dyn audio::AudioSink>>) {
        *self.audio.sink.lock().unwrap_or_else(|e| e.into_inner()) = sink;
    }
    /// Sound packets and bytes sent (host) or received (helper) so far.
    pub fn sound_counts(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (
            self.audio.packets.load(Relaxed),
            self.audio.bytes.load(Relaxed),
        )
    }
    pub fn stop(&self) {
        self.set_control(false);
        self.cancel.cancel();
    }
    pub fn set_control(&self, allowed: bool) {
        self.control.send_modify(|p| {
            p.allowed = allowed;
            p.generation += 1;
        });
    }
    pub fn input(&self, input: Input) -> Result<()> {
        input.validate()?;
        match self.input.try_send(input) {
            Ok(()) => Ok(()),
            // A move is superseded by the next one, so while the link is
            // slow a full queue drops it. Ending the session for it froze
            // the picture for the person moving the mouse.
            Err(mpsc::error::TrySendError::Full(Input::Move { .. })) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => {
                // Never silently lose a key release when the queue fills.
                self.stop();
                bail!(INPUT_FULL);
            }
            // The session is already over. Its own reason is what the
            // person needs: "queue is full" here hid that the computer had
            // ended it, and why.
            Err(mpsc::error::TrySendError::Closed(_)) => Err(anyhow!(self.end_reason())),
        }
    }
    /// Why the session ended, or that it has, once it is over.
    fn end_reason(&self) -> String {
        self.ended
            .lock()
            .ok()
            .and_then(|ended| ended.clone())
            .unwrap_or_else(|| ENDED.into())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}
pub(crate) struct Worker {
    connectivity: watch::Sender<Connectivity>,
    events: mpsc::Sender<Event>,
    frames: watch::Sender<Option<Arc<Frame>>>,
    damage: Arc<Mutex<Damage>>,
    received: Arc<std::sync::atomic::AtomicU64>,
    input: mpsc::Receiver<Input>,
    control: watch::Receiver<Permission>,
    control_tx: watch::Sender<Permission>,
    pub(crate) tools_tx: watch::Sender<bool>,
    client: watch::Sender<Option<tools::Client>>,
    pairing: mpsc::Receiver<(String, String)>,
    refresh: watch::Receiver<u64>,
    display: watch::Receiver<Option<u32>>,
    pub(crate) clipboard_read: watch::Sender<bool>,
    clipboard_rights: watch::Sender<ClipboardRights>,
    clipboard_out: mpsc::Receiver<String>,
    ended: Ended,
    cancel: CancellationToken,
    pub(crate) audio: Arc<audio::Link>,
    /// Which account the helper's tools run as: this process's own when
    /// `None`. Set by the copy the service starts (see `unattended`).
    pub(crate) who: Option<tools::Who>,
}
pub(crate) fn channels() -> (Session, Worker) {
    let (connectivity_tx, connectivity) = watch::channel(Connectivity::default());
    let (events_tx, events) = mpsc::channel(32);
    let (frames_tx, frames) = watch::channel(None);
    let (input, input_rx) = mpsc::channel(128);
    let (pairing, pairing_rx) = mpsc::channel(4);
    let (refresh, refresh_rx) = watch::channel(0u64);
    let (display, display_rx) = watch::channel(None);
    let (control, control_rx) = watch::channel(Permission {
        allowed: false,
        generation: 0,
    });
    // Off until somebody says otherwise, on both sides.
    let (tools_tx, _) = watch::channel(false);
    let (client_tx, client) = watch::channel(None);
    let (clipboard_read, _) = watch::channel(false);
    let (clipboard_rights_tx, clipboard_rights) = watch::channel(ClipboardRights::default());
    let (clipboard_out, clipboard_out_rx) = mpsc::channel(2);
    let cancel = CancellationToken::new();
    let damage = Arc::new(Mutex::new(Damage::default()));
    let received = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let ended = Ended::default();
    let audio = audio::Link::new();
    (
        Session {
            connectivity,
            events,
            frames,
            damage: damage.clone(),
            received: received.clone(),
            input,
            control: control.clone(),
            tools: tools_tx.clone(),
            client,
            pairing,
            refresh,
            display,
            clipboard_read: clipboard_read.clone(),
            clipboard_rights,
            clipboard_out,
            ended: ended.clone(),
            cancel: cancel.clone(),
            audio: audio.clone(),
        },
        Worker {
            connectivity: connectivity_tx,
            events: events_tx,
            frames: frames_tx,
            damage,
            received,
            input: input_rx,
            control: control_rx,
            control_tx: control.clone(),
            tools_tx,
            client: client_tx,
            pairing: pairing_rx,
            refresh: refresh_rx,
            display: display_rx,
            clipboard_read,
            clipboard_rights: clipboard_rights_tx,
            clipboard_out: clipboard_out_rx,
            ended,
            cancel,
            audio,
            who: None,
        },
    )
}
impl Worker {
    pub(crate) fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }
    pub(crate) async fn emit(&self, event: Event) -> Result<()> {
        // Noted before it is sent, so input refused from here on says why
        // the session ended rather than that it did.
        if let Event::Finished(Err(error)) = &event
            && let Ok(mut ended) = self.ended.lock()
        {
            *ended = Some(format!("{error:#}"));
        }
        self.events
            .send(event)
            .await
            .map_err(|_| anyhow!("Window closed"))
    }
}
pub fn host<F>(options: HostOptions, desktop: F) -> Session
where
    F: FnOnce() -> Result<Box<dyn Desktop>> + Send + 'static,
{
    let (session, mut worker) = channels();
    tokio::spawn(async move {
        let cancel = worker.cancel.clone();
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Ok(()),
            result = run_host(&mut worker, options, desktop) => result,
        };
        worker.cancel.cancel();
        let _ = worker.emit(Event::Finished(result)).await;
    });
    session
}
pub fn viewer(ticket: String, name: String, options: HostOptions) -> Session {
    viewer_as(ticket, name, options, None)
}
/// A viewer that connects with a lasting identity, so that if the person
/// being helped pairs this helper, later unattended connections are
/// recognised. `None` is a fresh identity for this session only.
pub fn viewer_as(
    ticket: String,
    name: String,
    options: HostOptions,
    key: Option<iroh::SecretKey>,
) -> Session {
    viewer_with(ticket, name, options, key, Abilities::default())
}
/// [`viewer_as`] for a helper whose tools send commands and file requests,
/// such as DeskVNC's agent plane. The person is asked about those
/// separately, and [`Session::tools`] is how they are sent once allowed.
pub fn viewer_with_tools(
    ticket: String,
    name: String,
    options: HostOptions,
    key: Option<iroh::SecretKey>,
) -> Session {
    viewer_with(
        ticket,
        name,
        options,
        key,
        Abilities {
            tools: true,
            video: false,
            video_area: false,
            clipboard: false,
            notices: false,
            desktop: false,
            displays: false,
        },
    )
}
/// [`viewer_as`] for a helper that says what more it can do.
pub fn viewer_with(
    ticket: String,
    name: String,
    options: HostOptions,
    key: Option<iroh::SecretKey>,
    abilities: Abilities,
) -> Session {
    let (session, mut worker) = channels();
    tokio::spawn(async move {
        let cancel = worker.cancel.clone();
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Ok(()),
            result = run_viewer(&mut worker, ticket, name, options, key, abilities) => result,
        };
        worker.cancel.cancel();
        let _ = worker.emit(Event::Finished(result)).await;
    });
    session
}
/// Whether an endpoint's address goes into, or comes out of, the public
/// address directory that lets a machine be reached by its ID alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Lookup {
    /// Attended sessions: the invitation carries the address.
    Off,
    /// An unattended machine, so helpers can find it by ID.
    Publish,
    /// A helper finding an unattended machine by ID. Nothing is published
    /// about the helper.
    Resolve,
    /// A helper dialling an address it was given. No relay, no directory
    /// and no port mapping: the only machine it contacts is that address.
    Direct,
}

/// What an endpoint may contact besides the addresses it dials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reach {
    /// Relays carry packets when no direct path works.
    pub relay: bool,
    /// The endpoint's own address goes to the public directory.
    pub publish: bool,
    /// Other machines are looked up in the public directory by ID.
    pub resolve: bool,
    /// The local router is asked to open a port (UPnP, PCP, NAT-PMP).
    pub port_mapping: bool,
}

/// The one place that decides which outside services an endpoint uses.
/// With relays off nothing goes to or comes from the directory either, and
/// a helper dialling an address uses none of them whatever the options say.
pub(crate) fn reach(options: &HostOptions, lookup: Lookup) -> Reach {
    let relay = options.relay && lookup != Lookup::Direct;
    Reach {
        relay,
        publish: relay && lookup == Lookup::Publish,
        resolve: relay && matches!(lookup, Lookup::Publish | Lookup::Resolve),
        port_mapping: lookup != Lookup::Direct && options.bind_ip.is_none(),
    }
}
async fn endpoint(options: &HostOptions) -> Result<Endpoint> {
    endpoint_with(options, None, Lookup::Off).await
}
/// How long a connection may hear nothing before it counts as lost.
///
/// QUIC's own default is thirty seconds, so a helper whose link died looked
/// at a frozen screen for half a minute before anything noticed and connected
/// again. Keep-alives go every five seconds whatever the screen does, so
/// fifteen is three missed in a row: long enough for a cellular blip, short
/// enough that a dead link is found and replaced quickly. Each side uses the
/// lower of the two values, so this holds against older copies too.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);

/// How much a new connection may send before its first acknowledgement.
///
/// QUIC starts at about 14 KB and doubles once a round trip. The first screen
/// is a few hundred kilobytes, so across an ocean, at a quarter of a second a
/// round trip, it took five round trips and arrived nearly two seconds after
/// connecting. Starting at 128 KB, paced rather than sent in a burst, halves
/// that. BBR measured no better than Cubic on the same links, so the default
/// controller stays.
const INITIAL_WINDOW: u64 = 128 * 1024;

fn transport_config() -> Result<iroh::endpoint::QuicTransportConfig> {
    let mut congestion = noq_proto::congestion::CubicConfig::default();
    congestion.initial_window(INITIAL_WINDOW);
    Ok(iroh::endpoint::QuicTransportConfig::builder()
        .max_idle_timeout(Some(
            IDLE_TIMEOUT
                .try_into()
                .map_err(|e| anyhow!("Invalid idle timeout: {e}"))?,
        ))
        .congestion_controller_factory(Arc::new(congestion))
        // Sound that waits more than a couple of tenths of a second is worth
        // less than the sound after it: past this the oldest is dropped.
        .datagram_send_buffer_size(crate::audio::SEND_BUFFER)
        .build())
}

pub(crate) async fn endpoint_with(
    options: &HostOptions,
    key: Option<iroh::SecretKey>,
    lookup: Lookup,
) -> Result<Endpoint> {
    // A machine waiting for unattended helpers sits on a port people can
    // type, so it can be dialled by address like a VNC server. Somebody else
    // on that port only costs it the address: it still answers by ID.
    if lookup == Lookup::Publish
        && let Ok(endpoint) = bind_endpoint(options, key.clone(), lookup, crate::direct::PORT).await
    {
        return Ok(endpoint);
    }
    bind_endpoint(options, key, lookup, 0).await
}
async fn bind_endpoint(
    options: &HostOptions,
    key: Option<iroh::SecretKey>,
    lookup: Lookup,
    port: u16,
) -> Result<Endpoint> {
    ensure!(
        options.bind_ip.is_none() || !options.relay,
        "Private interface mode cannot enable a relay"
    );
    let reach = reach(options, lookup);
    let relay = if !reach.relay {
        RelayMode::Disabled
    } else if let Some(url) = options.relay_url.as_ref().filter(|s| !s.trim().is_empty()) {
        RelayMode::Custom(iroh::RelayMap::from(parse_relay_url(url)?))
    } else {
        RelayMode::Default
    };
    // Minimal sets no address lookup and no relay. An invitation carries
    // the address, so an attended session needs no directory entry.
    let mut builder = Endpoint::builder(presets::Minimal);
    if reach.publish {
        builder = builder.address_lookup(iroh::address_lookup::PkarrPublisher::n0_dns());
    }
    if reach.resolve {
        builder = builder
            .address_lookup(iroh::address_lookup::PkarrResolver::n0_dns())
            .address_lookup(iroh::address_lookup::DnsAddressLookup::n0_dns());
    }
    if !reach.relay {
        // With no relay the network report has no server to probe and the
        // captive portal check none to ask. Said here too, so a change in
        // iroh's defaults cannot start either.
        builder = builder.net_report_config(iroh::endpoint::NetReportConfig::minimal());
    }
    if !reach.port_mapping {
        builder = builder.portmapper_config(iroh::endpoint::PortmapperConfig::Disabled);
    }
    builder = builder
        .relay_mode(relay)
        .alpns(vec![wire::ALPN.to_vec()])
        .dns_resolver(crate::dns::resolver())
        .transport_config(transport_config()?);
    if let Some(key) = key {
        builder = builder.secret_key(key);
    }
    if let Some(ip) = options.bind_ip {
        ensure!(
            !ip.is_unspecified() && !ip.is_multicast(),
            "Choose a specific local interface address"
        );
        builder = builder
            .clear_ip_transports()
            .bind_addr(std::net::SocketAddr::new(ip, port))?;
    } else if port != 0 {
        builder = builder
            .clear_ip_transports()
            .bind_addr(std::net::SocketAddr::from(([0, 0, 0, 0], port)))?
            .bind_addr_with_opts(
                std::net::SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port)),
                iroh::endpoint::BindOpts::default().set_is_required(false),
            )?;
    }
    Ok(builder.bind().await?)
}
pub fn validate_relay_url(value: &str) -> Result<()> {
    parse_relay_url(value).map(|_| ())
}
fn parse_relay_url(value: &str) -> Result<iroh::RelayUrl> {
    let url = value
        .trim()
        .parse::<iroh::RelayUrl>()
        .map_err(|_| anyhow!("Enter a valid HTTP or HTTPS iroh relay URL"))?;
    ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        "Use an HTTP or HTTPS iroh relay URL. TURN servers and tunnel hostnames are not interchangeable with iroh relays"
    );
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Relay URLs must not contain credentials, query parameters or fragments"
    );
    Ok(url)
}
fn route_snapshot(
    connection: &Connection,
) -> (Route, Option<Duration>, Option<std::net::SocketAddr>) {
    let paths = connection.paths();
    match paths.iter().find(|path| path.is_selected()) {
        Some(path) => {
            let direct = match path.remote_addr() {
                iroh::TransportAddr::Ip(addr) => Some(*addr),
                _ => None,
            };
            let route = if path.is_ip() {
                Route::Direct
            } else if path.is_relay() {
                Route::Relay
            } else {
                Route::Unknown
            };
            (route, Some(path.rtt()), direct)
        }
        None => (Route::Unknown, None, None),
    }
}
async fn monitor_route(connection: &Connection, updates: &watch::Sender<Connectivity>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let remote = Some(connection.remote_id());
    loop {
        tokio::select! {
            _ = connection.closed() => return,
            _ = tick.tick() => {
                let (route, rtt, direct_addr) = route_snapshot(connection);
                updates.send_modify(|info| {
                    info.route = Some(route);
                    info.rtt = rtt;
                    info.remote = remote;
                    info.direct_addr = direct_addr;
                });
            }
        }
    }
}
struct EndpointGuard(Endpoint);
/// An endpoint a session bound for itself, or one it shares with others.
enum Held {
    Own(#[allow(dead_code)] EndpointGuard),
    Shared(#[allow(dead_code)] crate::shared::Shared),
}
impl Drop for EndpointGuard {
    fn drop(&mut self) {
        let endpoint = self.0.clone();
        tokio::spawn(async move {
            endpoint.close().await;
        });
    }
}
/// Takes the clipboard rights away when a helper's session ends, so nothing
/// is sent to the next host before it says what it allows.
struct ForgetRights<'a>(&'a watch::Sender<ClipboardRights>);
impl Drop for ForgetRights<'_> {
    fn drop(&mut self) {
        self.0.send_replace(ClipboardRights::default());
    }
}
/// Takes the tools client away when a helper's session ends, however it ends.
/// The host's word on sound lasts as long as its session.
struct ForgetSound<'a>(&'a audio::Link);
impl Drop for ForgetSound<'_> {
    fn drop(&mut self) {
        self.0.offered.send_replace(None);
    }
}
struct ForgetClient<'a>(&'a watch::Sender<Option<tools::Client>>);
impl Drop for ForgetClient<'_> {
    fn drop(&mut self) {
        self.0.send_replace(None);
    }
}
struct Close(Connection);
impl Drop for Close {
    fn drop(&mut self) {
        self.0.close(0u8.into(), b"Session ended");
    }
}

async fn run_host<F>(worker: &mut Worker, options: HostOptions, desktop: F) -> Result<()>
where
    F: FnOnce() -> Result<Box<dyn Desktop>> + Send + 'static,
{
    worker
        .emit(Event::Status("Preparing your invitation".into()))
        .await?;
    let endpoint = endpoint(&options).await?;
    let _endpoint_guard = EndpointGuard(endpoint.clone());
    if options.relay
        && tokio::time::timeout(Duration::from_secs(12), endpoint.online())
            .await
            .is_err()
    {
        worker.connectivity.send_modify(|info| {
            info.warning = Some("Relay unavailable. Only directly reachable addresses may work. Check the relay and network settings before sharing this invitation".into());
        });
    }
    let mut secret = [0; 32];
    getrandom::fill(&mut secret).map_err(|e| anyhow!("Cannot generate invitation: {e}"))?;
    let invite = Invitation {
        version: 1,
        address: endpoint.addr(),
        secret,
        expires: wire::now() + wire::INVITE_SECONDS,
    };
    worker.emit(Event::Invitation(invite.encode()?)).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wire::INVITE_SECONDS);
    // Knocks are read off this loop, each on its own, so a helper that is
    // slow to say hello, or one the person is still deciding about, holds
    // up nobody else.
    let (knocks_tx, mut knocks) = mpsc::channel(8);
    let _door = AbortOnDrop(tokio::spawn(front_door(
        endpoint.clone(),
        Arc::new(invite),
        knocks_tx,
    )));
    let mut pending: Option<Asking> = None;
    let (asking, allowed) = loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline), if pending.is_none() => {
                bail!("Invitation expired. Create a new invitation");
            }
            knock = knocks.recv() => {
                let knock = knock.context("Listener closed")?;
                if pending.is_some() {
                    // The person has one helper's name in front of them. A
                    // second prompt would take its place under their hand,
                    // so the second helper is told plainly instead.
                    turn_away(knock.guard, knock.send, Message::Refused(
                        "Someone else is already asking to connect with this invitation. Try again in a minute, or ask for a new invitation".into(),
                    ));
                    continue;
                }
                let peer = knock.guard.0.remote_id().to_string();
                let (answer, decision) = oneshot::channel();
                // Whatever an earlier helper was allowed is not this one's.
                worker.tools_tx.send_replace(false);
                worker.clipboard_read.send_replace(false);
                worker
                    .emit(Event::Approval {
                        name: knock.name.clone(),
                        peer: peer.clone(),
                        tools: knock.tools,
                        clipboard: knock.clipboard,
                        answer,
                    })
                    .await?;
                pending = Some(Asking {
                    knock,
                    peer,
                    decision,
                    until: deadline.min(tokio::time::Instant::now() + APPROVAL_WAIT),
                });
            }
            outcome = settle(pending.as_mut()), if pending.is_some() => {
                // Dropping the question is what takes the prompt away: the
                // answer it holds closes, and the window sees that.
                let Some(asking) = pending.take() else { continue };
                match outcome {
                    Settled::Left => {}
                    Settled::Answered(Approval::View) => break (asking, false),
                    Settled::Answered(Approval::Control) => break (asking, true),
                    Settled::Answered(Approval::Deny) | Settled::Dropped => {
                        turn_away(asking.knock.guard, asking.knock.send, Message::Denied);
                    }
                    Settled::Unanswered => {
                        turn_away(asking.knock.guard, asking.knock.send, Message::Refused(
                            "Nobody answered on that computer. Ask the person there to look for the prompt, then try again".into(),
                        ));
                    }
                }
            }
        }
    };
    // The invitation is consumed by this session, even if the peer later
    // disconnects. Anyone else who knocks while it runs is told so.
    let _refusing = AbortOnDrop(tokio::spawn(async move {
        while let Some(knock) = knocks.recv().await {
            turn_away(
                knock.guard,
                knock.send,
                Message::Refused(
                    "This invitation is already in use. Ask the person for a new one".into(),
                ),
            );
        }
    }));
    let Asking { knock, peer, .. } = asking;
    let Knock {
        guard,
        send,
        recv,
        tools,
        screens,
        clipboard,
        notices,
        desktop_notices,
        ..
    } = knock;
    let connection = &guard.0;
    let result = serve(
        worker,
        connection,
        send,
        recv,
        peer,
        Offer {
            control: allowed,
            tools,
            clipboard,
            notices,
            desktop_notices,
            // The person here chose the screen they share.
            displays: false,
        },
        screens,
        desktop,
    )
    .await;
    close_served(connection, &result);
    drop(guard);
    endpoint.close().await;
    result
}
/// Marks this side's own change to control, generation `ours`, as seen. A
/// change the person made after it stays unseen, so the loop that tells the
/// helper still acts on it.
fn own_change_seen(control: &mut watch::Receiver<Permission>, ours: u64) {
    if control.borrow_and_update().generation != ours {
        control.mark_changed();
    }
}
/// `future`, or `why` alone if it takes longer than `limit`. With `.context`
/// the person read "Helper stopped responding: deadline has elapsed", the
/// last part being the timer's own words.
async fn within<T>(limit: Duration, future: impl Future<Output = T>, why: &str) -> Result<T> {
    tokio::time::timeout(limit, future)
        .await
        .map_err(|_| anyhow!("{why}"))
}
/// How long a helper may say nothing before the host takes it as gone. It
/// pings every second.
const HELPER_SILENCE: Duration = Duration::from_secs(5);
/// How often [`awake_within`] looks at the clock.
const AWAKE_TICK: Duration = Duration::from_millis(250);
/// [`within`], counting only the time this side was running to see an
/// answer. A machine short of processor time can leave a whole process
/// unscheduled for seconds: on a busy four core laptop the host's own
/// encodes of a few typed keys took 1 to 2.5 s and its input waited 3 s.
/// The helper's pings arrived meanwhile and sat unread. When the host ran
/// again, the five second timer had run out and was seen before the network
/// task had read them, and a session over a healthy link ended with "Helper
/// stopped responding". Here each look at the clock counts at most two
/// ticks, however long this side was away, so the pings that came while it
/// was are read before silence is called.
async fn awake_within<T>(limit: Duration, future: impl Future<Output = T>, why: &str) -> Result<T> {
    tokio::pin!(future);
    let mut silent = Duration::ZERO;
    let mut last = tokio::time::Instant::now();
    loop {
        tokio::select! {
            biased;
            value = &mut future => return Ok(value),
            _ = tokio::time::sleep(AWAKE_TICK) => {
                let now = tokio::time::Instant::now();
                silent += (now - last).min(AWAKE_TICK * 2);
                last = now;
                if silent >= limit {
                    bail!("{why}");
                }
            }
        }
    }
}
/// How long the person has to answer a helper before it is told nobody did.
const APPROVAL_WAIT: Duration = Duration::from_secs(60);
/// How long a new connection has to say hello before it is dropped.
const HELLO_WAIT: Duration = Duration::from_secs(5);
/// A helper that said hello with the right secret.
struct Knock {
    guard: Close,
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
    name: String,
    tools: bool,
    screens: Screens,
    clipboard: bool,
    /// It reads [`Message::Notice`].
    notices: bool,
    /// It reads [`HostNotice::Desktop`].
    desktop_notices: bool,
}
/// A knock the person is being asked about.
struct Asking {
    knock: Knock,
    peer: String,
    decision: oneshot::Receiver<Approval>,
    until: tokio::time::Instant,
}
enum Settled {
    Answered(Approval),
    /// Whoever held the prompt let it go without an answer.
    Dropped,
    Unanswered,
    /// The helper went away before anyone answered.
    Left,
}
async fn settle(asking: Option<&mut Asking>) -> Settled {
    let Some(asking) = asking else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = asking.knock.guard.0.closed() => Settled::Left,
        decision = tokio::time::timeout_at(asking.until, &mut asking.decision) => match decision {
            Ok(Ok(approval)) => Settled::Answered(approval),
            Ok(Err(_)) => Settled::Dropped,
            Err(_) => Settled::Unanswered,
        },
    }
}
/// Take every connection that arrives and read its hello on a task of its
/// own, passing on the ones that hold the invitation's secret.
async fn front_door(endpoint: Endpoint, invite: Arc<Invitation>, knocks: mpsc::Sender<Knock>) {
    while let Some(incoming) = endpoint.accept().await {
        let invite = invite.clone();
        let knocks = knocks.clone();
        tokio::spawn(async move {
            let handshake = async {
                let connection = incoming.await?;
                let guard = Close(connection.clone());
                let (send, mut recv) = connection.accept_bi().await?;
                let wire::Hello {
                    name,
                    tools,
                    screens,
                    clipboard,
                    notices,
                    desktop,
                } = wire::validate_hello(wire::read(&mut recv).await?, &invite)?;
                Ok::<_, anyhow::Error>(Knock {
                    guard,
                    send,
                    recv,
                    name,
                    tools,
                    screens,
                    clipboard,
                    notices,
                    desktop_notices: desktop,
                })
            };
            if let Ok(Ok(knock)) = tokio::time::timeout(HELLO_WAIT, handshake).await {
                let _ = knocks.send(knock).await;
            }
        });
    }
}
/// Tell a helper it is not coming in, and close once it has heard.
///
/// Closing at once could beat the message to the helper, which then saw only
/// "Session ended (code 0)" and no reason. The helper closes when it reads
/// the answer; three seconds is the most this waits for it, off the caller
/// so the next knock is not held up.
fn turn_away(guard: Close, mut send: iroh::endpoint::SendStream, message: Message) {
    tokio::spawn(async move {
        let _ = wire::write(&mut send, &message).await;
        let _ = send.finish();
        let connection = guard.0.clone();
        // The guard's own close ends it if the helper does not.
        let _ = tokio::time::timeout(Duration::from_secs(3), connection.closed()).await;
        drop(guard);
    });
}
pub(crate) struct AbortOnDrop<T>(pub(crate) tokio::task::JoinHandle<T>);
impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}
/// Run one session that has been let in: start the desktop, send screens,
/// apply input within the permission the person set, and stop when either
/// side does. Shared by attended and unattended sessions, so the rules for
/// what a helper can do are written once.
///
/// `offer.tools` and `offer.clipboard` are whether the helper said it can
/// send commands and file requests, and carry clipboard text. Whether it may
/// is the session's own permission for each, which the caller set before
/// this and the person can change at any time.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn serve<F>(
    worker: &mut Worker,
    connection: &Connection,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    peer: String,
    offer: Offer,
    screens: Screens,
    desktop: F,
) -> Result<()>
where
    F: FnOnce() -> Result<Box<dyn Desktop>> + Send + 'static,
{
    let Offer {
        control: allowed,
        tools,
        clipboard,
        notices,
        desktop_notices,
        displays,
    } = offer;
    let mut tools_rx = worker.tools_tx.subscribe();
    if !tools {
        // A helper that cannot send them is never allowed them, whatever was set.
        worker.tools_tx.send_replace(false);
    }
    let tools_now = *tools_rx.borrow_and_update();
    let mut read_rx = worker.clipboard_read.subscribe();
    if !clipboard {
        // Nor is one that cannot take clipboard text ever sent any.
        worker.clipboard_read.send_replace(false);
    }
    let read_now = *read_rx.borrow_and_update();
    // Nothing is controlled until the desktop is open. On Wayland that waits
    // for the person to answer the desktop's own sharing prompt, and until
    // then nothing is being shared at all.
    worker.control_tx.send_modify(|p| {
        p.allowed = false;
        p.generation += 1;
    });
    // Anything the person changes after this, while the desktop opens, is
    // their newer word on control and is kept below.
    let opening = worker.control.borrow().generation;
    let permission_rx = worker.control.clone();
    let input_permission = worker.control.clone();
    let (input_tx, input_rx) = mpsc::channel(128);
    let (screen_tx, screen_rx) = watch::channel(None::<Arc<Frame>>);
    let (shown_tx, shown_rx) = watch::channel((0u64, Instant::now()));
    let (refresh_tx, refresh_rx) = watch::channel(0u64);
    let (encoders_tx, encoders_rx) = oneshot::channel();
    let (opened_tx, opened_rx) = oneshot::channel();
    let (copied_tx, mut copied_rx) = mpsc::channel(4);
    // What the desktop last said about input reaching it. A watch, so the
    // helper always ends up told where things stand, however fast it changes.
    let (input_told, mut told_rx) = watch::channel(None::<HostNotice>);
    let changes: Changes = Arc::new(Mutex::new(Some(Vec::new())));
    // Which desktop the screen is on, and whether the next screen is the
    // first from a desktop just switched to.
    let (kind_tx, mut kind_rx) = watch::channel(DesktopKind::Normal);
    let switched = Arc::new(AtomicBool::new(false));
    // The displays there are and the one shown, for a helper that can ask
    // for another.
    let (displays_tx, mut displays_rx) = watch::channel(None::<HostDisplays>);
    // Sound, if this app can capture it, and the clock it and video are
    // stamped with.
    let sound = audio::captures().is_some();
    let av = audio::VideoSide::new(audio::Clock::new());
    let audio_link = worker.audio.clone();
    let mut sound_rx = audio_link.allowed.subscribe();
    let cancel = worker.cancel.clone();
    let clipboard_link = clipboard.then(|| ClipboardLink {
        read: worker.clipboard_read.subscribe(),
        copied: copied_tx,
        activity: worker.events.clone(),
    });
    let mut capture = tokio::task::spawn_blocking({
        let changes = changes.clone();
        let switch = Switch::new(kind_tx, switched.clone());
        move || {
            desktop_loop(
                desktop,
                input_rx,
                permission_rx,
                screen_tx,
                encoders_tx,
                opened_tx,
                changes,
                switch,
                clipboard_link,
                InputWatch::new(input_told),
                displays.then_some(displays_tx),
                cancel,
            )
        }
    });
    // The helper is let in now, so it stops waiting while the desktop opens.
    // Its input is dropped until then, since the permission above is off.
    wire::write(
        &mut send,
        &Message::Granted {
            control: allowed,
            tools: tools.then_some(tools_now),
            // What the helper may do once the desktop is open, as `control`
            // above: corrected below if the desktop has no clipboard.
            clipboard: clipboard.then_some(ClipboardRights {
                write: allowed,
                read: read_now,
            }),
            // The name it shows in Nearby, unless it found none to show.
            computer: Some(crate::nearby::computer_name()).filter(|n| n != "This computer"),
            audio: sound.then(|| *sound_rx.borrow_and_update()),
        },
    )
    .await?;
    worker
        .emit(Event::Status("Starting to share your screen".into()))
        .await?;
    // The person is told the screen is shared once it is. Saying so as soon
    // as they approved the helper put "Your screen is being shared" behind
    // GNOME's prompt that was still asking whether to share it.
    let (controllable, has_clipboard) = tokio::select! {
        opened = opened_rx => match opened {
            Ok(opened) => opened,
            // The desktop did not open, and the worker's result says why,
            // such as Cancel in the desktop's sharing prompt.
            Err(_) => return capture.await.context("Capture worker failed")?,
        },
        result = &mut capture => return result.context("Capture worker failed")?,
        _ = connection.closed() => return Ok(()),
    };
    // Approved for control, but the desktop takes no input: on GNOME, Allow
    // Remote Interaction was left off. The helper was told it had control,
    // and its first click ended the whole session with "Control was not
    // allowed". It is told it can only watch instead.
    // The person may have given or taken back control while the desktop
    // opened, say on the sharing screen during GNOME's prompt. Putting back
    // what they approved with lost that: the tick showed control, the
    // helper never heard of it, and only a second tick reached it.
    // Read and written in one step, so a tick that lands in between is not
    // overwritten unseen.
    let (mut wanted, mut control, mut ours) = (false, false, 0);
    worker.control_tx.send_modify(|p| {
        wanted = if p.generation == opening {
            allowed
        } else {
            p.allowed
        };
        control = wanted && controllable;
        p.allowed = control;
        p.generation += 1;
        ours = p.generation;
    });
    worker
        .emit(Event::Connected {
            peer,
            control,
            computer: None,
        })
        .await?;
    if control != allowed {
        wire::write(&mut send, &Message::Control(control)).await?;
    }
    if wanted && !controllable {
        if !allowed {
            // Ticked while the desktop opened: the tick goes back off.
            worker.emit(Event::Control(false)).await?;
        }
        worker.emit(Event::Status(NO_CONTROL.into())).await?;
    }
    // What the helper was told about the clipboard, and what is true now
    // that the desktop is open.
    let mut rights_sent = ClipboardRights {
        write: allowed,
        read: read_now,
    };
    let rights_now = |control: bool, read: bool| ClipboardRights {
        write: control && has_clipboard,
        read: read && has_clipboard,
    };
    if clipboard {
        if !has_clipboard && *read_rx.borrow() {
            worker.clipboard_read.send_replace(false);
            worker.emit(Event::Status(NO_CLIPBOARD.into())).await?;
        }
        let now = rights_now(control, *read_rx.borrow_and_update());
        if now != rights_sent {
            wire::write(&mut send, &Message::ClipboardRights(now)).await?;
            rights_sent = now;
        }
    }
    // The helper has been told. The loop below writes only what the person
    // changes later, which includes anything changed since control was set
    // above: marking that seen too lost a tick made while the helper was
    // being told, and the box stayed ticked on a screen that takes no input.
    own_change_seen(&mut worker.control, ours);
    let events = worker.events.clone();
    let control_tx = worker.control_tx.clone();
    let read_input = async {
        loop {
            let length = awake_within(
                HELPER_SILENCE,
                wire::read_length(&mut recv),
                "Helper stopped responding",
            )
            .await??;
            // Clipboard text can be a megabyte, which takes a while on a
            // slow link: the wait for a message is short, the wait for the
            // rest of one that has begun is not.
            let message = within(
                BODY_WAIT,
                wire::read_body(&mut recv, length),
                "Helper stopped responding",
            )
            .await??;
            match message {
                Message::Ping => {}
                // Only a helper that reads stamped video says this.
                Message::Listen(on) if sound => {
                    av.stamp.store(true, std::sync::atomic::Ordering::Relaxed);
                    audio_link.listen.send_replace(on);
                }
                Message::Refresh if screens.video() => {
                    refresh_tx.send_modify(|n| *n += 1);
                }
                Message::Shown(seq) if screens.acknowledged() => {
                    shown_tx.send_if_modified(|(shown, at)| {
                        let newer = seq > *shown;
                        if newer {
                            *shown = seq;
                            *at = Instant::now();
                        }
                        newer
                    });
                }
                Message::Input(input) => {
                    input.validate()?;
                    let permission = *input_permission.borrow();
                    if permission.allowed || matches!(input, Input::Release) {
                        match input_tx.try_send((permission.generation, ToDesktop::Input(input))) {
                            Ok(()) => {}
                            // The next move supersedes this one; dropping it
                            // while the screen is busy beats ending the session.
                            Err(mpsc::error::TrySendError::Full((
                                _,
                                ToDesktop::Input(Input::Move { .. }),
                            ))) => {}
                            // A computer too busy to keep up, say while a
                            // malware scan holds every core, is waited for.
                            // Not reading meanwhile slows the helper down
                            // through the link. Ending the session here cut
                            // people off mid sentence on a loaded Mac.
                            Err(mpsc::error::TrySendError::Full(event)) => {
                                tokio::time::timeout(INPUT_STALL, input_tx.send(event))
                                    .await
                                    .context("This computer stopped taking input. Session stopped")?
                                    .map_err(|_| anyhow!("Session ended"))?;
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => bail!("Session ended"),
                        }
                    }
                }
                // Text for the person's clipboard. Nothing the helper sends
                // here ends the session: what it may not do is refused and
                // the session goes on.
                Message::Clipboard(text) => {
                    let permission = *input_permission.borrow();
                    if !clipboard || !has_clipboard {
                        eprintln!(
                            "Refused clipboard text: this session does not carry the clipboard"
                        );
                    } else if !permission.allowed {
                        eprintln!("Refused clipboard text: the helper does not have control");
                    } else if let Err(error) = wire::check_clipboard(&text) {
                        eprintln!("Refused clipboard text: {error:#}");
                    } else {
                        // On the same queue as input, so the paste keys the
                        // helper sends after it find it on the clipboard.
                        tokio::time::timeout(
                            INPUT_STALL,
                            input_tx.send((permission.generation, ToDesktop::Paste(text))),
                        )
                        .await
                        .context("This computer stopped taking input. Session stopped")?
                        .map_err(|_| anyhow!("Session ended"))?;
                    }
                }
                // Which display is shown is the helper's own view, so it
                // needs no control, as scrolling its window needs none.
                Message::ShowDisplay(id) if displays => {
                    let epoch = input_permission.borrow().generation;
                    tokio::time::timeout(
                        INPUT_STALL,
                        input_tx.send((epoch, ToDesktop::Display(id))),
                    )
                    .await
                    .context("This computer stopped taking input. Session stopped")?
                    .map_err(|_| anyhow!("Session ended"))?;
                }
                _ => bail!("Unexpected helper message"),
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    let write_control = async {
        // Until the desktop loop ends, which says nothing more about input.
        let mut input_open = true;
        let mut kind_open = true;
        let mut displays_open = true;
        loop {
            tokio::select! {
                changed = worker.control.changed() => {
                    changed?;
                    let control = worker.control.borrow_and_update().allowed;
                    // Writing the clipboard follows control, and the helper
                    // is told after the control change itself.
                    let rights = rights_now(control && controllable, *read_rx.borrow());
                    if control && !controllable {
                        // Ticked on this side, but the desktop takes no
                        // input, so the helper stays a viewer and the tick
                        // goes back off with the reason.
                        let mut ours = 0;
                        control_tx.send_modify(|p| {
                            p.allowed = false;
                            p.generation += 1;
                            ours = p.generation;
                        });
                        own_change_seen(&mut worker.control, ours);
                        let _ = events.send(Event::Control(false)).await;
                        let _ = events.send(Event::Status(NO_CONTROL.into())).await;
                        continue;
                    }
                    wire::write(&mut send, &Message::Control(control)).await?;
                    if clipboard && rights != rights_sent {
                        wire::write(&mut send, &Message::ClipboardRights(rights)).await?;
                        rights_sent = rights;
                    }
                }
                changed = read_rx.changed(), if clipboard => {
                    changed?;
                    let read = *read_rx.borrow_and_update();
                    if read && !has_clipboard {
                        worker.clipboard_read.send_replace(false);
                        let _ = events.send(Event::Status(NO_CLIPBOARD.into())).await;
                        continue;
                    }
                    let rights = rights_now(worker.control.borrow().allowed, read);
                    if rights != rights_sent {
                        wire::write(&mut send, &Message::ClipboardRights(rights)).await?;
                        rights_sent = rights;
                    }
                }
                Some(text) = copied_rx.recv() => {
                    // Copied while reading was allowed, but the person may
                    // have stopped it since: then it stays here.
                    if !rights_sent.read || !*read_rx.borrow() {
                        continue;
                    }
                    let count = text.chars().count();
                    wire::write_message(&mut send, &Message::Clipboard(text)).await?;
                    let _ = events
                        .send(Event::Activity(format!(
                            "They got {count} characters you copied"
                        )))
                        .await;
                }
                Some((machine, name)) = worker.pairing.recv() => {
                    wire::write(&mut send, &Message::Paired { machine, name }).await?;
                }
                // Only a helper that said it reads notices hears these: an
                // older one ends the session on a message it does not know.
                changed = told_rx.changed(), if notices && input_open => {
                    if changed.is_err() {
                        input_open = false;
                        continue;
                    }
                    let notice = told_rx.borrow_and_update().clone();
                    if let Some(notice) = notice {
                        wire::write(&mut send, &Message::Notice(notice)).await?;
                    }
                }
                // A helper that reads it hears which desktop the screen is
                // on, so it can say why the picture changed under it.
                changed = kind_rx.changed(), if desktop_notices && kind_open => {
                    if changed.is_err() {
                        kind_open = false;
                        continue;
                    }
                    let kind = *kind_rx.borrow_and_update();
                    wire::write(&mut send, &Message::Notice(HostNotice::Desktop(kind))).await?;
                }
                changed = displays_rx.changed(), if displays && displays_open => {
                    if changed.is_err() {
                        displays_open = false;
                        continue;
                    }
                    let now = displays_rx.borrow_and_update().clone();
                    if let Some(now) = now {
                        wire::write(&mut send, &Message::Displays(now)).await?;
                    }
                }
                changed = tools_rx.changed(), if tools => {
                    changed?;
                    let now = *tools_rx.borrow_and_update();
                    wire::write(&mut send, &Message::Tools(now)).await?;
                }
                // Only a helper that has said anything about sound is told:
                // an older one ends the session on a message it does not know.
                changed = sound_rx.changed(), if sound => {
                    changed?;
                    let now = *sound_rx.borrow_and_update();
                    if av.stamp.load(std::sync::atomic::Ordering::Relaxed) {
                        wire::write(&mut send, &Message::Sound(now)).await?;
                    }
                }
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    let activity = worker.events.clone();
    let serve_tools = async {
        if !tools {
            return std::future::pending::<Result<()>>().await;
        }
        tools::serve(
            connection,
            worker.tools_tx.subscribe(),
            worker.who.clone(),
            move |line| {
                let activity = activity.clone();
                tokio::spawn(async move {
                    let _ = activity.send(Event::Activity(line)).await;
                });
            },
        )
        .await
    };
    // Reading from or writing to the helper failing is the link failing,
    // seen from this end. The helper connects again for that, unlike for a
    // capture that failed here, which another attempt would only repeat.
    let result = tokio::select! {
        _ = monitor_route(connection, &worker.connectivity) => Ok(()),
        result = read_input => result.map_err(link_lost),
        result = write_control => result.map_err(link_lost),
        result = serve_tools => result,
        result = audio::host(connection, audio_link.clone(), av.clone()), if sound => result,
        result = async {
            match screens {
                Screens::Tiles => {
                    send_updates(
                        connection, screen_rx, shown_rx, &changes, &switched, None, &av, false,
                    )
                    .await
                }
                Screens::Video | Screens::VideoArea => {
                    send_updates(
                        connection,
                        screen_rx,
                        shown_rx,
                        &changes,
                        &switched,
                        Some((encoders_rx, refresh_rx)),
                        &av,
                        screens == Screens::VideoArea,
                    )
                    .await
                }
                _ => send_screens(connection, screen_rx, screens == Screens::Jpeg).await,
            }
        } => result.map_err(link_lost),
        result = capture => result.context("Capture worker failed")?,
        _ = connection.closed() => Ok(()),
    };
    // The helper ending the session closes the connection, which the read
    // of its next message often notices before `closed` above does. That
    // read failing is the session ending as the helper meant it to, not the
    // link failing: said as an error, the person saw "connection lost:
    // closed by peer: Session ended (code 0)" in red after every normal end.
    if result.is_err() && ended_by_helper(connection) {
        return Ok(());
    }
    result
}

/// Did the helper close this connection on purpose, the way it ends every
/// session it leaves? A helper closes with code 0; a link that failed has no
/// application close at all, and this side closing is not the helper.
fn ended_by_helper(connection: &Connection) -> bool {
    matches!(
        connection.close_reason(),
        Some(iroh::endpoint::ConnectionError::ApplicationClosed(close))
            if close.error_code == 0u8.into()
    )
}

/// What a helper said it can do, put together with what the person let it
/// do: control, and whether it may ask for commands and carry clipboard text.
pub(crate) struct Offer {
    pub(crate) control: bool,
    pub(crate) tools: bool,
    pub(crate) clipboard: bool,
    /// The helper reads [`Message::Notice`], such as why its input is not
    /// reaching the computer. An older one is never sent any.
    pub(crate) notices: bool,
    /// The helper reads [`HostNotice::Desktop`] too.
    pub(crate) desktop_notices: bool,
    /// The helper may be told of this computer's displays and ask for
    /// another: it said it can, and nobody here chose the one it is shown.
    pub(crate) displays: bool,
}

/// What the person reads when they let a helper see what they copy on a
/// desktop whose clipboard nobody can reach.
const NO_CLIPBOARD: &str =
    "The helper cannot see what you copy: this computer's clipboard is not available to helpers";

/// How long the rest of a message may take once its length has arrived.
/// Clipboard text of a megabyte takes several seconds on a slow uplink.
const BODY_WAIT: Duration = Duration::from_secs(60);

/// How often the person's clipboard is looked at while the helper may see
/// what they copy.
const CLIPBOARD_POLL: Duration = Duration::from_millis(500);

/// What the helper sent for the desktop, in the order it sent it.
enum ToDesktop {
    Input(Input),
    /// Text for the person's clipboard. It goes in line with input, since a
    /// helper pastes by sending the text and then the paste keys.
    Paste(String),
    /// Show the display with this ID. In line with input, so a click sent
    /// before it lands on the display it was meant for.
    Display(u32),
}

/// The clipboard's side of the desktop loop, for a helper that carries it.
struct ClipboardLink {
    /// Whether the person lets the helper see what they copy.
    read: watch::Receiver<bool>,
    /// Text the person copied, for the helper.
    copied: mpsc::Sender<String>,
    activity: mpsc::Sender<Event>,
}

/// The desktop's clipboard as the loop that owns the desktop sees it: when
/// it last looked, and the text it last set, which must not go back to the
/// helper as if the person had copied it.
struct ClipboardWatch {
    link: ClipboardLink,
    next: Instant,
    /// The first look after reading is allowed only records where the
    /// clipboard stands, so nothing copied before then is sent.
    started: bool,
    set: Option<String>,
    /// The last failure, said once rather than twice a second.
    failed: Option<String>,
}
impl ClipboardWatch {
    fn new(link: ClipboardLink) -> Self {
        Self {
            link,
            next: Instant::now(),
            started: false,
            set: None,
            failed: None,
        }
    }
    /// Put the helper's text on the clipboard, if it still has the control
    /// it sent the text under.
    fn paste(
        &mut self,
        desktop: &mut dyn Desktop,
        permission: Permission,
        epoch: u64,
        text: String,
    ) {
        if !(permission.allowed && permission.generation == epoch) {
            eprintln!("Refused clipboard text: control changed before it was set");
            return;
        }
        match desktop.set_clipboard(&text) {
            Ok(()) => {
                let line = format!(
                    "They put {} characters on your clipboard",
                    text.chars().count()
                );
                let _ = self.link.activity.try_send(Event::Activity(line));
                self.set = Some(text);
            }
            Err(error) => eprintln!("Could not set the clipboard: {error:#}"),
        }
    }
    /// Look for what the person copied, while they let the helper see it.
    fn turn(&mut self, desktop: &mut dyn Desktop) {
        if !*self.link.read.borrow() {
            self.started = false;
            return;
        }
        let now = Instant::now();
        if now < self.next {
            return;
        }
        self.next = now + CLIPBOARD_POLL;
        let changed = match desktop.clipboard_changed() {
            Ok(changed) => {
                self.failed = None;
                changed
            }
            Err(error) => {
                let error = format!("{error:#}");
                if self.failed.as_ref() != Some(&error) {
                    eprintln!("Could not read the clipboard: {error}");
                    self.failed = Some(error);
                }
                return;
            }
        };
        if !std::mem::replace(&mut self.started, true) {
            return;
        }
        let Some(text) = changed else { return };
        if self.set.as_ref() == Some(&text) {
            // What the helper itself just put there.
            self.set = None;
            return;
        }
        self.set = None;
        if let Err(error) = wire::check_clipboard(&text) {
            eprintln!("Did not send what was copied: {error:#}");
            let _ = self.link.activity.try_send(Event::Activity(format!(
                "You copied {} characters, too many to send to them",
                text.chars().count()
            )));
            return;
        }
        let _ = self.link.copied.try_send(text);
    }
}

/// Whether the helper's input is reaching the desktop, said when that
/// changes rather than for every event dropped meanwhile.
struct InputWatch {
    /// What the helper was last told while input fails.
    failing: Option<HostNotice>,
    told: watch::Sender<Option<HostNotice>>,
}
impl InputWatch {
    fn new(told: watch::Sender<Option<HostNotice>>) -> Self {
        Self {
            failing: None,
            told,
        }
    }
    /// An event reached the desktop.
    fn worked(&mut self) {
        if self.failing.take().is_some() {
            eprintln!("Input reaches this computer again");
            self.told.send_replace(Some(HostNotice::InputBack));
        }
    }
    /// An event could not reach the desktop and was dropped. Said once for
    /// each run of failures, and again only if the reason changes.
    fn failed(&mut self, error: &anyhow::Error) {
        let notice = match error.downcast_ref::<InputUnavailable>() {
            Some(why) => HostNotice::input_unavailable(why.trouble, &why.reason),
            None => HostNotice::input_unavailable(InputTrouble::Other, &format!("{error:#}")),
        };
        if self.failing.as_ref() == Some(&notice) {
            return;
        }
        eprintln!(
            "The helper's input cannot reach this computer and is dropped until it can: {error:#}"
        );
        self.told.send_replace(Some(notice.clone()));
        self.failing = Some(notice);
    }
}

/// What the person reads when they allowed control but the desktop shares the
/// screen alone.
const NO_CONTROL: &str = "The helper can only watch: control was not allowed in the desktop's sharing prompt. To allow it, end the session and share again with Allow Remote Interaction switched on";

/// How long input may wait for a computer that has fallen behind before the
/// session is given up as stuck.
const INPUT_STALL: Duration = Duration::from_secs(20);

/// How soon to capture again while the screen is changing or someone is
/// using it: sixty screens a second, as often as a display draws.
const BUSY_CAPTURE: Duration = Duration::from_millis(16);
/// The same for a desktop that says what changed, which costs little to ask.
const POLL_CAPTURE: Duration = Duration::from_millis(2);
/// How soon to capture again on a screen that has stayed still for a while.
const IDLE_CAPTURE: Duration = Duration::from_millis(100);
/// How often the computer's displays are looked at, for a helper that can
/// choose between them.
const DISPLAY_POLL: Duration = Duration::from_secs(3);
/// How long a still screen stays on the busy pace after it last changed.
const BUSY_FOR: Duration = Duration::from_secs(1);

/// Which desktop the screen is on, as the desktop loop sees it, for the
/// helper and for the sender of screens.
struct Switch {
    told: watch::Sender<DesktopKind>,
    /// Set for the sender when the screen just handed over is the first
    /// from a desktop just switched to.
    switched: Arc<AtomicBool>,
    kind: DesktopKind,
    /// The desktop switched and no screen has come from the new one yet.
    pending: bool,
}
impl Switch {
    fn new(told: watch::Sender<DesktopKind>, switched: Arc<AtomicBool>) -> Self {
        Self {
            told,
            switched,
            kind: DesktopKind::Normal,
            pending: false,
        }
    }
    /// After every capture: what the desktop says it is on now.
    fn look(&mut self, kind: DesktopKind) {
        if kind == self.kind {
            return;
        }
        eprintln!("The screen is now on the {kind:?} desktop");
        self.kind = kind;
        self.pending = true;
        self.told.send_replace(kind);
    }
    /// A screen was handed to the sender.
    fn produced(&mut self) {
        if std::mem::take(&mut self.pending) {
            self.switched.store(true, Ordering::Release);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn desktop_loop<F>(
    factory: F,
    mut input: mpsc::Receiver<(u64, ToDesktop)>,
    permission: watch::Receiver<Permission>,
    screens: watch::Sender<Option<Arc<Frame>>>,
    encoders: oneshot::Sender<Option<VideoEncoders>>,
    opened: oneshot::Sender<(bool, bool)>,
    changes: Changes,
    switch: Switch,
    clipboard: Option<ClipboardLink>,
    mut input_watch: InputWatch,
    displays: Option<watch::Sender<Option<HostDisplays>>>,
    cancel: CancellationToken,
) -> Result<()>
where
    F: FnOnce() -> Result<Box<dyn Desktop>>,
{
    struct Release(Box<dyn Desktop>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let mut desktop = Release(factory()?);
    let _ = encoders.send(desktop.0.video());
    let has_clipboard = desktop.0.has_clipboard();
    let mut clipboard = clipboard.filter(|_| has_clipboard).map(ClipboardWatch::new);
    // Where the clipboard stands is noted before the person is told the
    // screen is shared. Noted after, a copy made just then was taken for
    // what was there before and never sent.
    if let Some(clipboard) = clipboard.as_mut() {
        clipboard.turn(desktop.0.as_mut());
    }
    let _ = opened.send((desktop.0.controllable(), has_clipboard));
    // Capture goes to a thread of its own where the desktop has one, and
    // the screens with it. Stopped with this loop, whichever way it ends.
    let poked = Arc::new(AtomicBool::new(false));
    // Which desktop the screen is on is seen where the screen is captured,
    // so the thread has `switch` while there is one.
    let mut switch = Some(switch);
    let start = |desktop: &mut dyn Desktop, switch: &mut Option<Switch>| {
        CaptureThread::start(desktop, &screens, &changes, switch, &poked, &cancel)
    };
    let mut thread = start(desktop.0.as_mut(), &mut switch)?;
    let mut displays = displays.map(DisplayWatch::new);
    let mut capturing = Capturing::new();
    let mut last_input = Instant::now();
    let mut generation = permission.borrow().generation;
    // After a typed character nothing more reaches the desktop until its
    // gap has passed, and what waits is held here in order.
    let mut held: Option<(u64, ToDesktop)> = None;
    let mut text_at = Instant::now();
    while !cancel.is_cancelled() {
        // A capture that failed ends the session, as on one thread.
        if thread.as_ref().is_some_and(CaptureThread::finished) {
            thread.take().context("Capture thread lost")?.end()?;
            break;
        }
        let current = *permission.borrow();
        if current.generation != generation || last_input.elapsed() > Duration::from_secs(2) {
            desktop.0.release();
            last_input = Instant::now();
        }
        generation = current.generation;
        for _ in 0..128 {
            let Some((epoch, event)) = held.take().or_else(|| input.try_recv().ok()) else {
                break;
            };
            if cancel.is_cancelled() {
                break;
            }
            if Instant::now() < text_at {
                held = Some((epoch, event));
                break;
            }
            let event = match event {
                ToDesktop::Input(Input::Text(text)) => {
                    // One character at a time where the desktop needs a gap
                    // between them, the rest held for the next turn.
                    let (first, rest) = split_text(&text, desktop.0.as_ref());
                    if !rest.is_empty() {
                        held = Some((epoch, ToDesktop::Input(Input::Text(rest.to_owned()))));
                    }
                    text_at = Instant::now() + desktop.0.text_gap(first);
                    Input::Text(first.to_owned())
                }
                ToDesktop::Input(event) => event,
                ToDesktop::Paste(text) => {
                    if let Some(clipboard) = clipboard.as_mut() {
                        clipboard.paste(desktop.0.as_mut(), *permission.borrow(), epoch, text);
                    }
                    last_input = Instant::now();
                    continue;
                }
                ToDesktop::Display(id) => {
                    // Nothing stays pressed on the display being left.
                    desktop.0.release();
                    // The old display's capture ends before the new one's
                    // begins: two at once on one thread's desktop is more
                    // than some systems allow.
                    if let Some(thread) = thread.take() {
                        switch = Some(thread.end()?);
                    }
                    match desktop.0.show_display(id) {
                        Ok(()) => {
                            // The next screen has nothing to do with the
                            // last one: all of it goes, sharp at once.
                            note_changes(&changes, None);
                            if let Some(switch) = switch.as_mut() {
                                switch.pending = true;
                            }
                        }
                        Err(error) => eprintln!("Could not switch displays: {error:#}"),
                    }
                    thread = start(desktop.0.as_mut(), &mut switch)?;
                    capturing = Capturing::new();
                    // Said whether or not it worked: the helper asked, and
                    // `shown` is the answer.
                    if let Some(displays) = displays.as_mut() {
                        displays.tell(desktop.0.as_mut());
                    }
                    continue;
                }
            };
            if matches!(event, Input::Release) {
                desktop.0.release();
            } else {
                let current = *permission.borrow();
                if current.allowed && current.generation == epoch {
                    // Input that cannot reach the desktop, such as a Mac at
                    // its lock screen, is dropped and the screen goes on
                    // being shared. Ending the session here cut the helper
                    // off on their first click after every reconnect, so
                    // they could not even watch.
                    match desktop.0.input(event) {
                        Ok(()) => {
                            input_watch.worked();
                            crate::stats::input();
                            // Show what the input did as soon as it is
                            // drawn, rather than at the next turn of the
                            // clock.
                            capturing.poke();
                            poked.store(true, Ordering::Release);
                        }
                        Err(error) => input_watch.failed(&error),
                    }
                }
            }
            last_input = Instant::now();
        }
        if cancel.is_cancelled() {
            break;
        }
        if let Some(clipboard) = clipboard.as_mut() {
            clipboard.turn(desktop.0.as_mut());
        }
        if let Some(displays) = displays.as_mut() {
            displays.turn(desktop.0.as_mut());
        }
        if let Some(switch) = switch.as_mut() {
            capturing.turn(
                &mut OnDesktop(desktop.0.as_mut()),
                &screens,
                &changes,
                switch,
                &cancel,
            )?;
        }
        // Input is looked for at least every millisecond: waiting up to four
        // here held each pointer move and key back two on average.
        let mut wait = capturing.wait();
        if held.is_some() {
            wait = wait.min(text_at.saturating_duration_since(Instant::now()));
        }
        std::thread::sleep(wait.max(Duration::from_micros(500)));
    }
    if let Some(thread) = thread {
        thread.end()?;
    }
    Ok(())
}

/// Capture on a thread of its own, and the way to end it and have back what
/// it was lent. Dropping it stops the thread too.
struct CaptureThread {
    thread: std::thread::JoinHandle<Result<Switch>>,
    stop: tokio_util::sync::DropGuard,
}
impl CaptureThread {
    /// Start one if the desktop has a capture that can go there, which then
    /// has `switch` until [`Self::end`].
    fn start(
        desktop: &mut dyn Desktop,
        screens: &watch::Sender<Option<Arc<Frame>>>,
        changes: &Changes,
        switch: &mut Option<Switch>,
        poked: &Arc<AtomicBool>,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>> {
        let Some(make) = capture_thread_wanted()
            .then(|| desktop.capture_thread())
            .flatten()
        else {
            return Ok(None);
        };
        let (screens, changes, switch, poked, stop) = (
            screens.clone(),
            changes.clone(),
            switch.take().context("Switch taken twice")?,
            poked.clone(),
            cancel.child_token(),
        );
        Ok(Some(Self {
            stop: stop.clone().drop_guard(),
            thread: std::thread::Builder::new()
                .name("boundary-capture".into())
                .spawn(move || capture_loop(make, screens, changes, switch, poked, stop))
                .context("Could not start the capture thread")?,
        }))
    }
    fn finished(&self) -> bool {
        self.thread.is_finished()
    }
    /// Stop it, wait for it, and say why it failed if it did.
    fn end(self) -> Result<Switch> {
        drop(self.stop);
        self.thread
            .join()
            .map_err(|_| anyhow!("The capture thread failed"))?
    }
}

/// The computer's displays as the helper was last told of them.
struct DisplayWatch {
    told: watch::Sender<Option<HostDisplays>>,
    look_at: Instant,
}
impl DisplayWatch {
    fn new(told: watch::Sender<Option<HostDisplays>>) -> Self {
        Self {
            told,
            look_at: Instant::now(),
        }
    }
    /// Look now and then, and tell the helper what changed.
    fn turn(&mut self, desktop: &mut dyn Desktop) {
        if Instant::now() < self.look_at {
            return;
        }
        let now = desktop.displays().map(HostDisplays::tidy);
        self.look_at = Instant::now() + DISPLAY_POLL;
        self.told.send_if_modified(|told| {
            let changed = now.is_some() && *told != now;
            if changed {
                *told = now;
            }
            changed
        });
    }
    /// Look now, and tell the helper even if nothing changed.
    fn tell(&mut self, desktop: &mut dyn Desktop) {
        if let Some(now) = desktop.displays() {
            self.told.send_replace(Some(now.tidy()));
        }
        self.look_at = Instant::now() + DISPLAY_POLL;
    }
}

/// Whether capture may have a thread of its own. `BOUNDARY_CAPTURE_THREAD=0`
/// keeps it on the desktop's thread, as before, to measure one against the
/// other.
fn capture_thread_wanted() -> bool {
    std::env::var_os("BOUNDARY_CAPTURE_THREAD").is_none_or(|v| v != "0")
}

/// A desktop's own capture, for the steps [`Capturing`] takes.
struct OnDesktop<'a>(&'a mut dyn Desktop);
impl crate::Capture for OnDesktop<'_> {
    fn capture_changed(&mut self) -> Result<Option<Frame>> {
        self.0.capture_changed()
    }
    fn capture_damage(&self) -> Option<Vec<Rect>> {
        self.0.capture_damage()
    }
    fn desktop_kind(&self) -> DesktopKind {
        self.0.desktop_kind()
    }
}

/// Capture on a thread of its own until `stop`, handing changed screens on.
/// Input that reached the desktop sets `poked`, and the next capture is at
/// once.
fn capture_loop(
    make: crate::CaptureMaker,
    screens: watch::Sender<Option<Arc<Frame>>>,
    changes: Changes,
    mut switch: Switch,
    poked: Arc<AtomicBool>,
    stop: CancellationToken,
) -> Result<Switch> {
    let mut capture = make()?;
    let mut capturing = Capturing::new();
    while !stop.is_cancelled() {
        if poked.swap(false, Ordering::AcqRel) {
            capturing.poke();
        }
        capturing.turn(capture.as_mut(), &screens, &changes, &mut switch, &stop)?;
        std::thread::sleep(capturing.wait().max(Duration::from_micros(500)));
    }
    Ok(switch)
}

/// When to capture next, and what was captured last.
struct Capturing {
    capture_at: Instant,
    last_change: Instant,
    last: Option<Arc<Frame>>,
}
impl Capturing {
    fn new() -> Self {
        Self {
            capture_at: Instant::now(),
            last_change: Instant::now(),
            last: None,
        }
    }
    /// Input reached the desktop: capture at once, and keep the busy pace.
    fn poke(&mut self) {
        self.capture_at = Instant::now();
        self.last_change = Instant::now();
    }
    /// How long until the next capture, a millisecond at most, so input is
    /// looked for at least that often.
    fn wait(&self) -> Duration {
        self.capture_at
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(1))
    }
    /// Capture if it is time, and hand the screen on if it changed.
    fn turn(
        &mut self,
        capture: &mut dyn crate::Capture,
        screens: &watch::Sender<Option<Arc<Frame>>>,
        changes: &Changes,
        switch: &mut Switch,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if Instant::now() < self.capture_at {
            return Ok(());
        }
        let started = Instant::now();
        // A still screen is not handed on: sending the same picture
        // again only costs the link.
        // A backend that says what changed saves comparing whole screens.
        let captured = capture.capture_changed()?;
        let damage = capture.capture_damage();
        switch.look(capture.desktop_kind());
        let told = damage.is_some();
        let changed = captured.as_ref().is_some_and(|frame| {
            damage.as_ref().map_or_else(
                || self.last.as_ref().is_none_or(|last| **last != *frame),
                |rects| !rects.is_empty() || self.last.is_none(),
            )
        });
        crate::stats::captured(started.elapsed(), changed);
        if let Some(frame) = captured.filter(|_| changed) {
            note_changes(changes, damage);
            switch.produced();
            let frame = Arc::new(frame);
            self.last = Some(frame.clone());
            self.last_change = Instant::now();
            if !cancel.is_cancelled() {
                screens.send_replace(Some(frame));
                crate::stats::produced();
            }
        }
        // A desktop that says what changed answers "nothing" for next to
        // nothing, so while it is busy it is asked eight times as often:
        // a change is then picked up within a few milliseconds of being
        // drawn, not up to a whole screen later.
        let pace = if self.last_change.elapsed() >= BUSY_FOR {
            IDLE_CAPTURE
        } else if told {
            POLL_CAPTURE
        } else {
            BUSY_CAPTURE
        };
        self.capture_at = started + pace;
        Ok(())
    }
}
/// The first character of `text` and the rest, where the desktop wants a gap
/// between characters, or the whole text where it does not.
fn split_text<'a>(text: &'a str, desktop: &dyn Desktop) -> (&'a str, &'a str) {
    match text.char_indices().nth(1) {
        Some((at, _)) if !desktop.text_gap(&text[..at]).is_zero() => text.split_at(at),
        _ => (text, ""),
    }
}
/// How long one screen may take to reach the helper before it is given up.
/// A whole screen is several hundred kilobytes, and on a slow uplink, such as
/// a cellular one through a relay, it can take seconds. Giving up sooner threw
/// away nearly every screen there and left the helper looking at a still
/// picture. Only the newest screen is ever waiting, so a slow link gets fewer
/// screens rather than late ones.
const SCREEN_DEADLINE: Duration = Duration::from_secs(15);

/// Whole screens, one stream each, to a helper that does not take updates.
async fn send_screens(
    connection: &Connection,
    mut screens: watch::Receiver<Option<Arc<Frame>>>,
    jpeg: bool,
) -> Result<()> {
    loop {
        if screens.changed().await.is_err() {
            // The capture worker has stopped, and its own result says why.
            // Ending here first reported "channel closed" to the helper
            // instead, and the real reason, such as a missing permission,
            // was lost.
            return std::future::pending().await;
        }
        let frame = screens
            .borrow_and_update()
            .clone()
            .context("Missing screen")?;
        let bytes = tokio::task::spawn_blocking(move || {
            if jpeg {
                frame.encode_jpeg()
            } else {
                frame.encode()
            }
        })
        .await??;
        let mut stream = connection.open_uni().await?;
        let result = tokio::time::timeout(SCREEN_DEADLINE, async {
            stream.write_all(&bytes).await?;
            stream.finish()?;
            stream.stopped().await?;
            Ok::<(), anyhow::Error>(())
        })
        .await;
        match result {
            Ok(result) => result?,
            Err(_) => {
                let _ = stream.reset(1u8.into());
            }
        }
    }
}

/// Changes this small are encoded, and updates this small drawn, on the
/// task that has them rather than on a blocking thread.
const SMALL_PIXELS: u64 = 128 * 128;
const SMALL_BYTES: usize = 32 * 1024;
/// An update this small does not count against the most in flight.
const TINY_BYTES: u64 = 8 * 1024;
/// However small, at most this many updates on their way.
const MAX_ANY_IN_FLIGHT: usize = 64;

/// At most this many updates wait to be shown, however small they are.
const MAX_UPDATES_IN_FLIGHT: usize = 12;
/// The same for pictures of video, which are small and come many a second:
/// twelve held a link with a 300 ms round trip to forty a second. The bytes
/// in flight are still held to the congestion window.
const MAX_VIDEO_IN_FLIGHT: usize = 32;
/// The longest video waits after a picture for the link to carry it.
const MAX_VIDEO_GAP: Duration = Duration::from_millis(250);
/// Data allowed on its way before the link has measured itself.
const MIN_BYTES_IN_FLIGHT: u64 = 128 * 1024;

/// How long the helper may say nothing about updates on their way before
/// the link is taken for broken. A helper whose acknowledgements stopped
/// while its pings went on held a host at twelve updates in flight for
/// good: nothing more was sent, and nothing ended the session. As long as
/// one screen may take to go ([`SCREEN_DEADLINE`]), since an update not
/// answered in that time was not going to be.
const ACK_DEADLINE: Duration = SCREEN_DEADLINE;

/// The last update the helper said it had shown, and when that came in.
/// The time is taken as the answer is read: the sender looks at answers
/// only when it next has a screen, and timing them then made a 1 ms round
/// trip over loopback read as 500 ms on a screen changing twice a second.
type Answered = (u64, Instant);

/// Wait for the helper to say it has shown more. `since` is when it last
/// said anything about what is on its way ([`Pace::unanswered_since`]).
/// False when the session is ending; an error once it has been silent for
/// [`ACK_DEADLINE`], which ends the session as a lost link, so the helper
/// connects again and starts from a whole screen.
async fn answer(shown: &mut watch::Receiver<Answered>, since: Option<Instant>) -> Result<bool> {
    let deadline = since.map_or_else(
        || tokio::time::Instant::now() + ACK_DEADLINE,
        |since| tokio::time::Instant::from_std(since + ACK_DEADLINE),
    );
    match tokio::time::timeout_at(deadline, shown.changed()).await {
        Ok(changed) => Ok(changed.is_ok()),
        Err(_) => bail!(
            "The helper stopped saying it was shown screens for {} s",
            ACK_DEADLINE.as_secs()
        ),
    }
}

/// Bytes the link carries in one round trip, as its congestion window has
/// measured it.
fn window(connection: &Connection) -> u64 {
    connection
        .paths()
        .iter()
        .find(|path| path.is_selected())
        .map_or(0, |path| path.stats().cwnd)
        .max(MIN_BYTES_IN_FLIGHT)
}

/// JPEG quality of the whole screen sent when motion stops, after video
/// drew over it. Higher than for ordinary tiles: it goes once per stop, and
/// it is the picture that sits there while the person reads.
const SETTLED_QUALITY: u8 = 80;

/// For a helper that decodes video: where the desktop's encoders come from,
/// once it has started, and the helper's requests for the whole screen.
/// What changed on the screen since the sender last took a capture, as the
/// desktop said, or `None` when it did not say and screens must be compared.
type Changes = Arc<Mutex<Option<Vec<Rect>>>>;

/// Add what the desktop said changed in the screen just captured.
fn note_changes(changes: &Mutex<Option<Vec<Rect>>>, damage: Option<Vec<Rect>>) {
    let mut changes = changes.lock().unwrap_or_else(|e| e.into_inner());
    match (changes.as_mut(), damage) {
        // Bounded, for a sender that never takes them, as for whole screens.
        (Some(known), Some(rects)) if known.len() + rects.len() <= 4096 => known.extend(rects),
        _ => *changes = None,
    }
}

type VideoSetup = (
    oneshot::Receiver<Option<VideoEncoders>>,
    watch::Receiver<u64>,
);

/// One video encoder and the screens it was made for.
struct Video {
    encoder: Box<dyn VideoEncoder>,
    /// The size of the screen it encodes from.
    width: u32,
    height: u32,
    /// The part of that screen it covers, `None` for all of it.
    area: Option<Rect>,
    /// How many times smaller than that part each side of its pictures is.
    scale: u32,
    /// Nothing has been sent from this encoder yet.
    fresh: bool,
    rate: (u32, u32),
    /// The usual size of a picture, to tell a cut by.
    typical: usize,
}

/// The host's side of a stream of updates: what the helper holds, and
/// whether moving screens go as video. Moved to a blocking thread for each
/// update, since encoding takes milliseconds.
struct Coder {
    tiles: screen::Encoder,
    /// Each message carries a kind, on a stream to a helper that takes video.
    framed: bool,
    encoders: Option<VideoEncoders>,
    video: Option<Video>,
    /// How much less than the link's rate the encoder is asked for. Kept
    /// across encoders: the next one overshoots as the last did.
    ask: video::Ask,
    policy: video::Policy,
    /// The capture before this one, to tell how much of the screen moved.
    last: Option<Arc<Frame>>,
    /// A cut, not sent yet (see [`Coder::video`]).
    held: Option<Unit>,
    /// The link carries a cut's tiles in a few milliseconds.
    fast: bool,
    /// The video encoder's name was logged.
    named: bool,
    /// The helper draws video into part of the screen, stretched
    /// ([`wire::Screens::VideoArea`]), and this host is willing to send it.
    areas: bool,
    /// The part of the screen this run of video covers, `None` for all.
    area: Option<Rect>,
    /// How much smaller than the screen video is made.
    scale: video::Scale,
    /// The size of the screen the helper last got as tiles: video for part
    /// of the screen is only sent onto a screen of that size.
    tiles_size: Option<(u32, u32)>,
}
enum Work {
    /// A new capture, and what the desktop said changed since the last one
    /// taken, when it said.
    Capture(Arc<Frame>, Option<Vec<Rect>>),
    /// The screen has stopped moving: sharp tiles for what video drew
    /// visibly wrong.
    Settle(Arc<Frame>),
    /// The whole screen, sharp, as when the helper asked.
    Whole(Arc<Frame>),
}
impl Coder {
    fn new(framed: bool, areas: bool) -> Self {
        let mut tiles = screen::Encoder::default();
        if framed {
            tiles.lossless();
        }
        // `BOUNDARY_VIDEO_AREA=0` sends whole screens of video at full size
        // to every helper, as before, for measuring against.
        let areas = areas && std::env::var("BOUNDARY_VIDEO_AREA").map_or(true, |v| v != "0");
        Self {
            tiles,
            framed,
            encoders: None,
            video: None,
            ask: video::Ask::default(),
            policy: video::Policy::default(),
            last: None,
            held: None,
            fast: false,
            named: false,
            areas,
            area: None,
            scale: video::Scale::default(),
            tiles_size: None,
        }
    }
    /// Tiles of `frame` went to the helper, so its screen is that size.
    fn sent_tiles(&mut self, frame: &Frame) {
        self.tiles_size = Some((frame.width, frame.height));
    }
    /// The message that carries a picture of video.
    fn unit_message(seq: u64, unit: &Unit) -> Vec<u8> {
        match unit.area {
            Some(area) => video::encode_area_unit(
                seq,
                area,
                unit.width,
                unit.height,
                &unit.encoded,
                unit.fresh,
            ),
            None => video::encode_unit(seq, unit.width, unit.height, &unit.encoded, unit.fresh),
        }
    }
    /// The messages that carry `work` to the helper, numbered from `seq` on,
    /// or none when there is nothing new to send.
    fn work(
        &mut self,
        work: Work,
        seq: u64,
        rate: (u32, u32),
        now: Instant,
    ) -> Result<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        let mut next = seq;
        match work {
            Work::Settle(frame) => {
                self.policy.settle(now);
                self.last = Some(frame.clone());
                // A cut held back and never followed by motion: the screen
                // changed to something new and stayed. Its picture of video
                // is not sent, so the whole screen goes as tiles, exact where
                // it has few colours. Sending both cost 364 KB of video and
                // then 738 KB of tiles on the shaped 30 ms link.
                let cut = self.drop_held();
                let video = self
                    .video
                    .as_mut()
                    .filter(|_| !cut)
                    .filter(|v| v.width == frame.width && v.height == frame.height)
                    .filter(|v| !v.fresh);
                let stale = match video {
                    // Whole screen, full size: compare with what it drew.
                    Some(v) if v.area.is_none() && v.scale == 1 => v
                        .encoder
                        .shown()
                        .map(|shown| video::stale_tiles(&frame, &shown)),
                    // Part of the screen, or smaller: only that part.
                    Some(v) => {
                        let area = v.area.unwrap_or(Rect {
                            x: 0,
                            y: 0,
                            width: frame.width,
                            height: frame.height,
                        });
                        let shown = if v.scale == 1 {
                            v.encoder.shown()
                        } else {
                            None
                        };
                        Some(video::stale_in_area(&frame, area, v.scale, shown.as_ref()))
                    }
                    None => None,
                };
                crate::stats::phase("shadow", now.elapsed());
                self.sent_tiles(&frame);
                let update = match stale {
                    Some(stale) => {
                        crate::stats::phase("compare", now.elapsed());
                        self.tiles.refine(frame, &stale, next, SETTLED_QUALITY)?
                    }
                    None => {
                        self.tiles.reset();
                        self.tiles.update_at(frame, next, SETTLED_QUALITY)?
                    }
                };
                crate::stats::phase("tiles", now.elapsed());
                out.extend(update.map(|u| self.kind(u)));
            }
            Work::Whole(frame) => {
                self.drop_held();
                // A helper asks for the whole screen when what it holds went
                // stale under video, as when a decoder there lost its place.
                // Video after this starts from a keyframe, so that decoder
                // can follow it again rather than stay lost while the screen
                // keeps moving.
                if let Some(video) = self.video.as_mut() {
                    video.fresh = true;
                }
                self.policy.stop();
                self.tiles.reset();
                self.last = Some(frame.clone());
                self.sent_tiles(&frame);
                out.extend(
                    self.tiles
                        .update_at(frame, next, SETTLED_QUALITY)?
                        .map(|u| self.kind(u)),
                );
            }
            Work::Capture(frame, damage) => {
                // Motion went on after a cut: send it after all, first.
                if let Some(held) = self.held.take() {
                    out.push(Self::unit_message(next, &held));
                    next += 1;
                }
                let whole = Rect {
                    x: 0,
                    y: 0,
                    width: frame.width,
                    height: frame.height,
                };
                let (share, bounds) = match (&self.last, &damage) {
                    (Some(last), _) if last.width != frame.width || last.height != frame.height => {
                        (1.0, Some(whole))
                    }
                    (Some(_), Some(rects)) => (
                        video::damage_share(rects, frame.width, frame.height),
                        video::damage_bounds(rects, frame.width, frame.height),
                    ),
                    (Some(last), None) => video::changed_tiles(last, &frame),
                    (None, _) => (1.0, Some(whole)),
                };
                self.last = Some(frame.clone());
                let choice = match self.encoders {
                    Some(_) => self.policy.capture(share, now),
                    None => video::Choice::Tiles,
                };
                if let video::Choice::Video { start } = choice {
                    self.follow(start, bounds, &frame);
                }
                match choice {
                    video::Choice::Tiles => {
                        self.sent_tiles(&frame);
                        out.extend(
                            self.tiles
                                .update_with(frame, next, crate::JPEG_QUALITY, damage.as_deref())?
                                .map(|u| self.kind(u)),
                        )
                    }
                    video::Choice::Video { start } => match self.passed_video(&frame, rate) {
                        Ok(Some(held)) if held.cut && self.fast => {
                            // On a fast link nothing is gained by waiting to
                            // see whether the screen stays: the screen goes
                            // as tiles now, exact where it has few colours,
                            // and video, if the motion goes on, starts again
                            // from a keyframe.
                            drop(held);
                            if let Some(video) = self.video.as_mut() {
                                video.fresh = true;
                            }
                            self.policy.settle(now);
                            self.tiles.reset();
                            self.sent_tiles(&frame);
                            out.extend(
                                self.tiles
                                    .update_at(frame, next, SETTLED_QUALITY)?
                                    .map(|u| self.kind(u)),
                            );
                        }
                        Ok(Some(held)) if held.cut => self.held = Some(held),
                        Ok(Some(unit)) => out.push(Self::unit_message(next, &unit)),
                        Ok(None) => {}
                        Err(_) => {
                            // An encoder that failed is not tried again in
                            // this session. What video already drew is
                            // replaced by the whole screen as tiles.
                            self.encoders = None;
                            self.video = None;
                            self.policy.stop();
                            if !start {
                                self.tiles.reset();
                            }
                            self.sent_tiles(&frame);
                            out.extend(
                                self.tiles
                                    .update_at(frame, next, crate::JPEG_QUALITY)?
                                    .map(|u| self.kind(u)),
                            );
                        }
                    },
                }
            }
        }
        for message in &out {
            ensure!(
                message.len() <= wire::MAX_FRAME,
                "Encoded screen is too large"
            );
        }
        Ok(out)
    }
    /// Forget a picture held back as a cut. The helper's decoder never gets
    /// it, so the encoder starts again from a keyframe, and the host's own
    /// decoded copy, which did get it, is not trusted until then.
    fn drop_held(&mut self) -> bool {
        if self.held.take().is_none() {
            return false;
        }
        if let Some(video) = self.video.as_mut() {
            video.fresh = true;
        }
        true
    }
    /// A tile update as it goes on this stream.
    fn kind(&self, mut update: Vec<u8>) -> Vec<u8> {
        if self.framed {
            update.insert(0, video::KIND_TILES);
        }
        update
    }
    /// A capture as video, which the tile encoder then did not see.
    fn passed_video(&mut self, frame: &Frame, rate: (u32, u32)) -> Result<Option<Unit>> {
        self.tiles.passed();
        self.video(frame, rate)
    }
    /// Which part of the screen this run of video covers, now that a capture
    /// changed within `bounds`. A run starts on the part that moved; a change
    /// outside it later makes it larger, never smaller, so everything that
    /// changed while video ran is in it, and the helper's tiles outside it
    /// stay true.
    fn follow(&mut self, start: bool, bounds: Option<Rect>, frame: &Frame) {
        if !self.areas || self.tiles_size != Some((frame.width, frame.height)) {
            self.area = None;
            return;
        }
        if start {
            self.area = bounds.and_then(|b| video::video_area(b, frame.width, frame.height));
        } else if let (Some(area), Some(b)) = (self.area, bounds)
            && !video::contains(area, b)
        {
            self.area = video::video_area(video::union(area, b), frame.width, frame.height);
        }
    }
    fn video(&mut self, frame: &Frame, rate: (u32, u32)) -> Result<Option<Unit>> {
        let whole = Rect {
            x: 0,
            y: 0,
            width: frame.width,
            height: frame.height,
        };
        // Part of the screen, or smaller, only onto the screen the helper has.
        let areas = self.areas && self.tiles_size == Some((frame.width, frame.height));
        let area = self.area.filter(|_| areas);
        let part = area.unwrap_or(whole);
        let scale = if areas {
            self.scale.choose(
                part.width as u64 * part.height as u64,
                self.ask.rate(rate.0),
                rate.1,
            )
        } else {
            1
        };
        let video = match self.video.take() {
            Some(v)
                if v.width == frame.width
                    && v.height == frame.height
                    && v.area == area
                    && v.scale == scale =>
            {
                v
            }
            _ => {
                let make = self.encoders.as_ref().context("No video encoder")?;
                let (width, height) = if area.is_none() && scale == 1 {
                    (frame.width, frame.height)
                } else {
                    video::shrunk(part, scale)
                };
                let encoder = make(width, height)?;
                // Once a session, so a measurement says what encoded it.
                if !std::mem::replace(&mut self.named, true) {
                    eprintln!("Video encoder: {} at {width}x{height}", encoder.name());
                }
                if crate::stats::enabled() {
                    eprintln!(
                        "VIDEO {width}x{height} for {}x{} at {},{} (scale {scale})",
                        part.width, part.height, part.x, part.y
                    );
                }
                Video {
                    encoder,
                    width: frame.width,
                    height: frame.height,
                    area,
                    scale,
                    fresh: true,
                    rate: (0, 0),
                    typical: 0,
                }
            }
        };
        let video = self.video.insert(video);
        let asked = (self.ask.rate(rate.0), rate.1);
        // Small swings in the measured link are left alone: an encoder told
        // a new rate every screen spends its bits unevenly.
        let swing = (asked.0 as f64 / video.rate.0.max(1) as f64 - 1.0).abs();
        if video.fresh || swing > 0.15 || asked.1 != video.rate.1 {
            video.encoder.set_rate(asked.0, asked.1);
            video.rate = asked;
        }
        // Only a new encoder starts with a keyframe. When video starts again
        // after the screen settled, the helper's decoder still holds the
        // picture this encoder last made, so the next one follows on from it:
        // a keyframe there cost a third of a second on a slow link before
        // the first moving picture.
        let shrunk = (video.area.is_some() || video.scale > 1)
            .then(|| video::shrink(frame, part, video.scale));
        let picture = shrunk.as_ref().unwrap_or(frame);
        let encoding = Instant::now();
        let mut encoded = video.encoder.encode(picture, video.fresh)?;
        self.scale.encoded(
            picture.width as u64 * picture.height as u64,
            encoding.elapsed(),
        );
        video::shown_at_once(&mut encoded);
        if encoded.data.is_empty() {
            // The encoder skipped this screen to keep to its rate.
            ensure!(!video.fresh, "The video encoder skipped a keyframe");
            return Ok(None);
        }
        ensure!(
            !video.fresh || encoded.keyframe,
            "The video encoder did not start with a keyframe"
        );
        let size = encoded.data.len();
        // A picture many times the usual size is a cut to something new,
        // which video does badly. It is held back for a moment: if the screen
        // then stays still, tiles serve better.
        let cut =
            !video.fresh && video.typical > 0 && size > (video.typical * CUT_TIMES).max(CUT_BYTES);
        // A keyframe starts the count again: the pictures after one are
        // large while the encoder finds its rate, and counted as cuts they
        // dropped each other and started over from a keyframe every time.
        if video.fresh || video.typical == 0 {
            video.typical = size;
        } else if !cut {
            video.typical = (video.typical * 7 + size) / 8;
        }
        // A keyframe or a cut is big by nature, not by overshooting.
        if !video.fresh && !cut && !encoded.keyframe {
            self.ask.made(rate.0, size);
        }
        let fresh = std::mem::replace(&mut video.fresh, false);
        let (width, height) = shrunk
            .as_ref()
            .map_or((frame.width, frame.height), |s| (s.width, s.height));
        Ok(Some(Unit {
            encoded,
            width,
            height,
            area: shrunk.is_some().then_some(part),
            fresh,
            cut,
        }))
    }
}

/// A picture of video this many times the usual size, and at least this
/// big, is held back as a cut. On the bench a cut to a page of text was
/// 364 KB, and the biggest picture of a scroll 70 KB: at 64 KB scrolls were
/// taken for cuts, and each started the video over from a keyframe.
const CUT_TIMES: usize = 6;
const CUT_BYTES: usize = 160 * 1024;

/// A picture of video, encoded, not yet numbered.
struct Unit {
    encoded: video::Encoded,
    /// The picture's own size.
    width: u32,
    height: u32,
    /// The part of the screen it is drawn into, `None` for all of it at
    /// the picture's size.
    area: Option<Rect>,
    fresh: bool,
    cut: bool,
}

/// The bit rate and screens a second video should aim at on this link now:
/// what the congestion window allows, lowered by the pacer while the link
/// queues.
fn link_rate(connection: &Connection, pace: &mut Pace, av: &audio::VideoSide) -> (u32, u32) {
    let (cwnd, rtt) = connection
        .paths()
        .iter()
        .find(|path| path.is_selected())
        .map_or((MIN_BYTES_IN_FLIGHT, Duration::from_millis(100)), |path| {
            (path.stats().cwnd, path.rtt())
        });
    let bits = pace.bitrate(video::bitrate(cwnd.max(MIN_BYTES_IN_FLIGHT), rtt));
    // Room for sound while it plays.
    let bits = crate::pace::less_audio(bits, av.bitrate.load(std::sync::atomic::Ordering::Relaxed));
    (bits, video::frame_rate(bits))
}

/// Whether the link carries 100 Mbit/s or more, as its congestion window
/// over the round trip says.
fn link_fast(connection: &Connection) -> bool {
    connection
        .paths()
        .iter()
        .find(|path| path.is_selected())
        .is_some_and(|path| {
            let rtt = path.rtt().max(Duration::from_micros(200)).as_secs_f64();
            path.stats().cwnd as f64 * 8.0 / rtt >= 100e6
        })
}

/// Changed rectangles, one update after another on a single stream, to a
/// helper that takes them, and video while much of the screen moves to one
/// that decodes it.
///
/// Updates are not waited on one at a time: that cost a round trip per
/// screen, which across an ocean was most of a second. Instead about one
/// round trip of them may be on their way, as the helper's acknowledgements
/// tell ([`Pace`]). Past that the sender waits, and only the newest capture
/// is encoded when it goes on, so a slow link gets fewer updates rather than
/// late ones. Video follows the same rule, and its bit rate follows the
/// link, so a slow link gets fewer and smaller pictures rather than a queue.
#[allow(clippy::too_many_arguments)]
async fn send_updates(
    connection: &Connection,
    mut screens: watch::Receiver<Option<Arc<Frame>>>,
    mut shown: watch::Receiver<Answered>,
    changes: &Mutex<Option<Vec<Rect>>>,
    switched: &AtomicBool,
    video: Option<VideoSetup>,
    av: &audio::VideoSide,
    areas: bool,
) -> Result<()> {
    let framed = video.is_some();
    let (mut encoders, mut refresh) = match video {
        Some((encoders, refresh)) => (Some(encoders), Some(refresh)),
        None => (None, None),
    };
    let mut stream = connection.open_uni().await?;
    stream
        .write_all(if framed {
            screen::MAGIC_VIDEO
        } else {
            screen::MAGIC
        })
        .await?;
    let mut coder = Some(Coder::new(framed, areas));
    let mut seq = 0u64;
    let mut pace = Pace::new(Instant::now());
    let mut next_video = tokio::time::Instant::now();
    // When the screen being sent was taken, as near as this loop knows:
    // when it took it from the capture.
    let mut captured = Instant::now();
    loop {
        loop {
            let (acked, at) = *shown.borrow_and_update();
            pace.on_ack(acked, at);
            let most = if coder.as_ref().is_some_and(|c| c.policy.on_video()) {
                MAX_VIDEO_IN_FLIGHT
            } else {
                MAX_UPDATES_IN_FLIGHT
            };
            let limit = pace.limit(window(connection), MIN_BYTES_IN_FLIGHT);
            // A tiny update does not count against the most in flight: a
            // menu bar indicator macOS animates while the screen is shared
            // kept six of twelve on their way, 1.8 KB each, and a window
            // switch on the i5 waited 35 to 57 ms behind them. The bytes
            // still count.
            let counted = pace.count_over(TINY_BYTES).min(pace.count());
            if pace.count() == 0
                || (counted < most && pace.count() < MAX_ANY_IN_FLIGHT && pace.bytes() < limit)
            {
                break;
            }
            pace.on_full(Instant::now());
            let waiting = Instant::now();
            if !answer(&mut shown, pace.unanswered_since()).await? {
                return std::future::pending().await;
            }
            crate::stats::waited(waiting.elapsed());
        }
        let mut working = coder.take().context("Screen encoder lost")?;
        // The desktop says what it encodes with as soon as it starts, which
        // is before its first screen.
        if let Some(receiver) = encoders.as_mut()
            && let Ok(found) = receiver.try_recv()
        {
            working.encoders = found;
            encoders = None;
        }
        let settles = working
            .policy
            .settles_at()
            .map(tokio::time::Instant::from_std);
        let on_video = working.policy.on_video();
        coder = Some(working);
        // A capture waiting is looked at before the settle timer: while the
        // link was full nothing was looked at, and the timer ran out on a
        // screen that never stopped moving. That sent a whole sharp screen
        // in the middle of every scroll on a slow link.
        let work = tokio::select! {
            biased;
            // The helper asking for the screen comes first: while the screen
            // keeps moving there is always a capture waiting, and an agent
            // that asked would never be answered.
            Ok(()) = async {
                match refresh.as_mut() {
                    Some(refresh) => refresh.changed().await,
                    None => std::future::pending().await,
                }
            } => {
                match screens.borrow_and_update().clone() {
                    Some(frame) => Work::Whole(frame),
                    None => continue,
                }
            }
            changed = screens.changed() => {
                if changed.is_err() {
                    return std::future::pending().await;
                }
                if on_video {
                    // No more screens a second than the link was given:
                    // wait, then take the newest.
                    tokio::time::sleep_until(next_video).await;
                }
                let frame = screens.borrow_and_update().clone().context("Missing screen")?;
                captured = Instant::now();
                crate::stats::taken();
                let damage = changes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .replace(Vec::new());
                // The first screen from a desktop just switched to, such as
                // a UAC prompt, is a cut to something new that then sits
                // still: it goes sharp at once, as for a helper that asked
                // for the whole screen. As video it went as a blurred
                // keyframe first and was made sharp a tenth of a second
                // later.
                if switched.swap(false, Ordering::AcqRel) {
                    Work::Whole(frame)
                } else {
                    Work::Capture(frame, damage)
                }
            }
            _ = tokio::time::sleep_until(settles.unwrap_or_else(tokio::time::Instant::now)), if settles.is_some() => {
                match screens.borrow_and_update().clone() {
                    Some(frame) => Work::Settle(frame),
                    None => continue,
                }
            }
        };
        let rate = link_rate(connection, &mut pace, av);
        let mut working = coder.take().context("Screen encoder lost")?;
        working.fast = link_fast(connection);
        let next = seq + 1;
        let began = tokio::time::Instant::now();
        // A pointer or a caret is a millisecond of work at most, done here:
        // handing it to a blocking thread and back cost more than that.
        let small = !working.policy.on_video()
            && matches!(&work, Work::Capture(_, Some(rects))
                if rects.iter().map(|r| r.width as u64 * r.height as u64).sum::<u64>() <= SMALL_PIXELS);
        let (working, update) = if small {
            let update = working.work(work, next, rate, Instant::now());
            (working, update)
        } else {
            tokio::task::spawn_blocking(move || {
                let update = working.work(work, next, rate, Instant::now());
                (working, update)
            })
            .await?
        };
        crate::stats::encoded(began.elapsed());
        if working.policy.on_video() {
            // From when this screen was taken, not from when its encoding
            // ended: counting from the end added the encoding time to every
            // screen, which held video to 33 to 38 screens a second where
            // it took 10 to 15 ms. A little under the interval, so that a
            // capture landing just before the deadline is not put off a
            // whole screen.
            //
            // Nor more bits than the link was given: an encoder that makes
            // pictures larger than it was asked to, as VideoToolbox on the
            // Intel i5 did at four times its rate, waits for them to go.
            let interval = Duration::from_secs(1) / rate.1.max(1) * 9 / 10;
            let bytes: usize = update.as_ref().map_or(0, |u| u.iter().map(Vec::len).sum());
            // Never more than a quarter second, though: a picture larger than
            // the rate allows once is better sent late than motion stopping.
            let spent = Duration::from_secs_f64(bytes as f64 * 8.0 / rate.0.max(1) as f64)
                .min(MAX_VIDEO_GAP);
            next_video = began + interval.max(spent);
        }
        coder = Some(working);
        for update in update? {
            // Video carries when its screen was taken, for a helper that
            // lines it up with sound.
            let update = if av.stamp.load(std::sync::atomic::Ordering::Relaxed) {
                video::stamp_unit(update, av.clock.micros(captured))
            } else {
                update
            };
            seq += 1;
            let writing = Instant::now();
            tokio::time::timeout(SCREEN_DEADLINE, async {
                stream
                    .write_all(&(update.len() as u32).to_be_bytes())
                    .await?;
                stream.write_all(&update).await
            })
            .await
            .context("The helper stopped taking screens")??;
            crate::stats::sent(writing.elapsed());
            crate::stats::written();
            crate::stats::each(
                update[0],
                update.len(),
                pace.count(),
                began.elapsed(),
                || {
                    format!(
                        "video {} kbit/s, link {:.0} kbit/s, rtt {:?}, queue {:?}",
                        rate.0 / 1000,
                        pace.rate().unwrap_or(0.0) / 1000.0,
                        pace.min_rtt().unwrap_or_default(),
                        pace.queue().unwrap_or_default()
                    )
                },
            );
            pace.on_send(seq, update.len() as u64, Instant::now());
        }
    }
}
/// Said when an invitation could only have worked through a relay.
pub(crate) const NO_DIRECT_ROUTE: &str =
    "Cannot reach that computer directly. Never use relays is on, so no relay was tried";
fn viewer_network_options(invitation: &Invitation, mut options: HostOptions) -> HostOptions {
    let advertised = invitation
        .address
        .relay_urls()
        .next()
        .map(ToString::to_string);
    if advertised.is_none() {
        options.relay = false;
        options.relay_url = None;
    } else if options.relay && options.relay_url.is_none() {
        options.relay_url = advertised;
    }
    options
}
async fn run_viewer(
    worker: &mut Worker,
    ticket: String,
    name: String,
    options: HostOptions,
    key: Option<iroh::SecretKey>,
    abilities: Abilities,
) -> Result<()> {
    let invitation = Invitation::decode(&ticket)?;
    // The helper turned relays off, but the other side offers one.
    let refused_relay = !options.relay && invitation.address.relay_urls().next().is_some();
    // A host without a relay address must not cause the helper to use public relays.
    // For a relayed ticket, use its advertised relay rather than adding n0 defaults.
    let options = viewer_network_options(&invitation, options);
    ensure!(
        !name.trim().is_empty() && name.len() <= 80 && !name.chars().any(char::is_control),
        "Enter a helper name of at most 80 bytes"
    );
    worker
        .emit(Event::Status(
            "Connecting to the person needing help".into(),
        ))
        .await?;
    // With a lasting key, share the endpoint other sessions as that helper
    // already use, so the relay does not drop one for the other.
    let (endpoint, _endpoint_guard) = match key {
        Some(key) => {
            let shared = crate::shared::helper(&options, key).await?;
            ((*shared).clone(), Held::Shared(shared))
        }
        None => {
            let endpoint = endpoint_with(&options, None, Lookup::Off).await?;
            (endpoint.clone(), Held::Own(EndpointGuard(endpoint)))
        }
    };
    let connection = within(
        Duration::from_secs(25),
        endpoint.connect(invitation.address, wire::ALPN),
        if refused_relay {
            NO_DIRECT_ROUTE
        } else {
            "Connection timed out"
        },
    )
    .await??;
    let guard = Close(connection.clone());
    let (mut send, recv) = connection.open_bi().await?;
    wire::write(
        &mut send,
        &Message::Hello {
            version: 1,
            secret: invitation.secret,
            name,
            tools: abilities.tools,
            jpeg: true,
            tiles: true,
            video: abilities.codecs(),
            clipboard: abilities.clipboard,
            notices: abilities.notices,
            desktop: abilities.desktop,
        },
    )
    .await?;
    let result = watch_session(
        worker,
        &connection,
        send,
        recv,
        ATTENDED_WAIT,
        abilities.notices,
        false,
    )
    .await;
    drop(guard);
    if matches!(_endpoint_guard, Held::Own(_)) {
        endpoint.close().await;
    }
    result
}
/// What a helper reads while the person they invited decides.
pub const ATTENDED_WAIT: &str = "Waiting for the person to approve sharing";
/// What a helper reads while an unattended computer checks it. A paired
/// helper or the right password is let straight in, and only an unknown
/// helper is put to whoever is at the computer, so this does not say a
/// person has to approve.
pub const UNATTENDED_WAIT: &str = "Waiting for the computer to let you in";

/// The helper's side of a session once its request is on the wire: wait to
/// be let in, saying `waiting` meanwhile, then show screens, send input and
/// keep the session alive. Shared by invitations and unattended connections.
pub(crate) async fn watch_session(
    worker: &mut Worker,
    connection: &Connection,
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
    waiting: &str,
    notices: bool,
    displays: bool,
) -> Result<()> {
    let result = watch(worker, connection, send, recv, waiting, notices, displays).await;
    if result.is_err() && connection.close_reason().is_none() {
        // A stream can end a moment before the close that explains it, so
        // give the reason a moment to land rather than report the symptom.
        let _ = tokio::time::timeout(Duration::from_secs(1), connection.closed()).await;
    }
    // The computer's own reason beats whatever read or write noticed first,
    // which is only ever "connection lost" or a stream ending early.
    if let Some(error) = ended_by_host(connection) {
        return Err(error);
    }
    match result {
        Err(error) if !closed_by_peer(connection) && error.downcast_ref::<Refusal>().is_none() => {
            Err(link_lost(error))
        }
        other => other,
    }
}

/// The computer, or the person at it, said no. Read before the computer has
/// closed the connection, so the close cannot be what tells this apart from a
/// link that failed.
#[derive(Debug)]
struct Refusal(String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

/// An error that means the link failed, not that anyone ended the session:
/// a timeout, a reset, a computer that stopped answering. Only this is worth
/// connecting again for. A computer that turned the helper away, or whose
/// person ended the session, closed it on purpose, and connecting again would
/// overrule them.
///
/// It wraps the error rather than adding a line to it, so what the person
/// reads is unchanged.
#[derive(Debug)]
pub struct LinkLost(anyhow::Error);

impl std::fmt::Display for LinkLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for LinkLost {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

impl LinkLost {
    /// Is this error a link failure, worth connecting again for?
    pub fn is(error: &anyhow::Error) -> bool {
        error.downcast_ref::<LinkLost>().is_some()
    }
}

pub(crate) fn link_lost(error: anyhow::Error) -> anyhow::Error {
    if LinkLost::is(&error) {
        error
    } else {
        anyhow::Error::new(LinkLost(error))
    }
}

/// Did the other side close this connection on purpose?
///
/// A close with no reason is not a decision. It is what QUIC sends when the
/// computer dropped the connection without a word, such as a knock it gave
/// up reading while it was starting, or its whole endpoint shutting down as
/// DeskVNC Support quit for an update. Taking those as the person ending the
/// session left the helper with a dead window instead of connecting again.
fn closed_by_peer(connection: &Connection) -> bool {
    matches!(
        connection.close_reason(),
        Some(iroh::endpoint::ConnectionError::ApplicationClosed(close)) if !close.reason.is_empty()
    )
}

/// `notices` is whether this helper said it reads [`Message::Notice`].
async fn watch(
    worker: &mut Worker,
    connection: &Connection,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    waiting: &str,
    notices: bool,
    displays: bool,
) -> Result<()> {
    worker.emit(Event::Status(waiting.into())).await?;
    let grant: Message = within(
        Duration::from_secs(65),
        wire::read(&mut recv),
        "Approval timed out",
    )
    .await??;
    let (control, tools, clipboard, computer, sound) = match grant {
        Message::Granted {
            control,
            tools,
            clipboard,
            computer,
            audio,
        } => (
            control,
            tools,
            clipboard,
            computer.and_then(computer_label),
            audio,
        ),
        Message::Refused(reason) => return Err(Refusal(reason).into()),
        _ => return Err(Refusal("The person declined this connection".into()).into()),
    };
    // Only a host that answered about tools serves them. One that did not is
    // older than they are, and a request sent to it would wait on a stream
    // nothing reads.
    if let Some(allowed) = tools {
        worker.tools_tx.send_replace(allowed);
        worker.client.send_replace(Some(tools::Client::new(
            connection.clone(),
            worker.tools_tx.subscribe(),
        )));
    }
    let _forget = ForgetClient(&worker.client);
    let _forget_rights = ForgetRights(&worker.clipboard_rights);
    worker
        .emit(Event::Connected {
            peer: connection.remote_id().to_string(),
            control,
            computer,
        })
        .await?;
    // Only a host that answered about the clipboard serves it, and only it
    // is ever sent clipboard text.
    if let Some(rights) = clipboard {
        worker.clipboard_rights.send_replace(rights);
        worker.emit(Event::ClipboardRights(rights)).await?;
    }
    let clipboard_rights = worker.clipboard_rights.clone();
    let events = worker.events.clone();
    let tools_tx = worker.tools_tx.clone();
    // Only a host that said it sends sound is ever asked for it. Whatever
    // this side wants now is said first, which also tells the host this
    // helper reads stamped video.
    let audio_link = worker.audio.clone();
    audio_link.offered.send_replace(sound);
    let _forget_sound = ForgetSound(&audio_link);
    let mut listen_rx = audio_link.listen.subscribe();
    if sound.is_some() {
        let now = *listen_rx.borrow_and_update();
        wire::write(&mut send, &Message::Listen(now)).await?;
    }
    let (shown_tx, mut shown_rx) = watch::channel(0u64);
    // Whether the host's updates said it sends video, the only kind of host
    // that is asked for the screen again.
    let (video_tx, video_rx) = watch::channel(false);
    let refresh = &mut worker.refresh;
    refresh.borrow_and_update();
    // Whether the host said which displays it has, the only kind of host
    // that is asked for another.
    let (offered_tx, offered_rx) = watch::channel(false);
    let display = &mut worker.display;
    display.borrow_and_update();
    let read_control = async {
        loop {
            match wire::read_message(&mut recv).await? {
                Message::Control(value) => {
                    events.send(Event::Control(value)).await?;
                }
                Message::ClipboardRights(rights) if clipboard.is_some() => {
                    clipboard_rights.send_replace(rights);
                    events.send(Event::ClipboardRights(rights)).await?;
                }
                // What the person copied. Text over the limit, or sent
                // after reading was stopped, is dropped and the session
                // goes on.
                Message::Clipboard(text) if clipboard.is_some() => {
                    if !clipboard_rights.borrow().read {
                        eprintln!("Dropped clipboard text the computer was not allowed to send");
                    } else if let Err(error) = wire::check_clipboard(&text) {
                        eprintln!("Dropped clipboard text: {error:#}");
                    } else {
                        events.send(Event::ClipboardText(text)).await?;
                    }
                }
                Message::Tools(value) if tools.is_some() => {
                    tools_tx.send_replace(value);
                    events.send(Event::Tools(value)).await?;
                }
                Message::Paired { machine, name } => {
                    events.send(Event::Paired { machine, name }).await?;
                }
                Message::Notice(notice) if notices => {
                    events.send(Event::Notice(notice)).await?;
                }
                Message::Sound(allowed) if sound.is_some() => {
                    audio_link.offered.send_replace(Some(allowed));
                }
                Message::Displays(now) if displays => {
                    offered_tx.send_replace(true);
                    events.send(Event::Displays(now.tidy())).await?;
                }
                _ => bail!("Unexpected host message"),
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    let rights = worker.clipboard_rights.subscribe();
    let clipboard_out = &mut worker.clipboard_out;
    let write_input = async {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            let message = tokio::select! {
                // Clipboard text is looked at first: it was queued before any
                // input still waiting, such as the paste keys that follow it,
                // and must reach the host ahead of them.
                biased;
                Some(text) = clipboard_out.recv() => {
                    // Checked when it was queued; checked again in case the
                    // host took the right away meanwhile.
                    if clipboard.is_none() || !rights.borrow().write {
                        continue;
                    }
                    tokio::time::timeout(BODY_WAIT, wire::write_message(&mut send, &Message::Clipboard(text)))
                        .await
                        .context("Input connection stalled")??;
                    continue;
                }
                // Acknowledgements are a single latest value each, so they
                // never hold input up, and a stream of input never holds
                // them up either.
                Ok(()) = shown_rx.changed() => Message::Shown(*shown_rx.borrow_and_update()),
                Ok(()) = listen_rx.changed(), if sound.is_some() => {
                    Message::Listen(*listen_rx.borrow_and_update())
                }
                Ok(()) = refresh.changed() => {
                    refresh.borrow_and_update();
                    if !*video_rx.borrow() {
                        continue;
                    }
                    Message::Refresh
                }
                Ok(()) = display.changed() => {
                    let wanted = *display.borrow_and_update();
                    match wanted {
                        Some(id) if *offered_rx.borrow() => Message::ShowDisplay(id),
                        _ => continue,
                    }
                }
                event = worker.input.recv() => Message::Input(event.context("Window closed")?),
                _ = tick.tick() => Message::Ping,
            };
            tokio::time::timeout(Duration::from_secs(3), wire::write(&mut send, &message))
                .await
                .context("Input connection stalled")??;
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    let (frames, damage) = (&worker.frames, &*worker.damage);
    let received = &*worker.received;
    let read_frames = async {
        loop {
            let mut stream = connection.accept_uni().await?;
            let mut head = [0u8; 4];
            match stream.read_exact(&mut head).await {
                Ok(()) => {}
                Err(iroh::endpoint::ReadExactError::ReadError(
                    iroh::endpoint::ReadError::Reset(_),
                )) => continue,
                Err(error) => return Err(error.into()),
            }
            if &head == screen::MAGIC {
                return read_updates(frames, damage, received, stream, &shown_tx, false).await;
            }
            if &head == screen::MAGIC_VIDEO {
                video_tx.send_replace(true);
                return read_updates(frames, damage, received, stream, &shown_tx, true).await;
            }
            let rest = match tokio::time::timeout(
                SCREEN_DEADLINE,
                stream.read_to_end(wire::MAX_FRAME - head.len()),
            )
            .await
            {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(iroh::endpoint::ReadToEndError::Read(
                    iroh::endpoint::ReadError::Reset(_),
                ))) => continue,
                Ok(Err(error)) => return Err(error.into()),
                Err(_) => {
                    let _ = stream.stop(1u8.into());
                    continue;
                }
            };
            let bytes = [&head[..], &rest].concat();
            received.fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
            let frame = tokio::task::spawn_blocking(move || Frame::decode(&bytes)).await??;
            show(frames, damage, Arc::new(frame), None);
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {
        _ = monitor_route(connection, &worker.connectivity) => Ok(()),
        result = read_control => result,
        result = write_input => result,
        result = read_frames => result,
        // A link that cannot carry sound still carries the screen.
        _ = async {
            if sound.is_none() {
                return std::future::pending().await;
            }
            if let Err(error) = audio::receive(connection, &audio_link).await {
                eprintln!("Sound stopped: {error:#}");
            }
            std::future::pending::<()>().await
        } => Ok(()),
        _ = connection.closed() => Ok(()),
    }
}

/// Draw each update from a host that sends them, and say when it is shown.
async fn read_updates(
    frames: &watch::Sender<Option<Arc<Frame>>>,
    damage: &Mutex<Damage>,
    received: &std::sync::atomic::AtomicU64,
    mut stream: iroh::endpoint::RecvStream,
    shown: &watch::Sender<u64>,
    video: bool,
) -> Result<()> {
    let mut canvas = Some(screen::Canvas::default());
    loop {
        let mut length = [0u8; 4];
        stream.read_exact(&mut length).await?;
        let length = video::bounded(u32::from_be_bytes(length) as usize)?;
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).await?;
        let mut skip = 0;
        received.fetch_add(length as u64 + 4, std::sync::atomic::Ordering::Relaxed);
        if video {
            match bytes[0] {
                video::KIND_TILES => skip = 1,
                video::KIND_VIDEO => {
                    let (seq, unit) = video::decode_unit(&bytes[1..])?;
                    show_video(frames, damage, unit);
                    shown.send_replace(seq);
                    continue;
                }
                // Only sent to a helper that named it, as this one did.
                video::KIND_VIDEO_AREA => {
                    let (seq, unit) = video::decode_area_unit(&bytes[1..])?;
                    show_video(frames, damage, unit);
                    shown.send_replace(seq);
                    continue;
                }
                // A kind a newer host sends that this helper does not know
                // carries nothing it has to draw.
                _ => continue,
            }
        }
        let mut drawing = canvas.take().context("Screen lost")?;
        // A small update is drawn here, as on the host's side.
        let (drawing, result) = if bytes.len() <= SMALL_BYTES {
            let result = drawing.apply(&bytes[skip..]);
            (drawing, result)
        } else {
            tokio::task::spawn_blocking(move || {
                let result = drawing.apply(&bytes[skip..]);
                (drawing, result)
            })
            .await?
        };
        canvas = Some(drawing);
        let (seq, frame, rects) = result?;
        show(frames, damage, frame, Some(rects));
        shown.send_replace(seq);
    }
}

/// Close code for a session the shared computer ended because something went
/// wrong there. The close reason carries what, for the helper to read.
const ENDED_WITH_REASON: u8 = 2;

/// Close code for a session the shared computer ended because the link to
/// the helper failed, such as the helper going silent. The helper treats it
/// as a lost link and connects again.
const LINK_FAILED: u8 = 3;

/// Close a session that was served, telling the helper why when it failed.
///
/// Before this, every session closed with the same "Session ended", so a
/// helper whose session was cut short by, say, a Mac without Screen Recording
/// permission saw only "connection lost" while the reason sat on a screen
/// nobody was looking at.
pub(crate) fn close_served(connection: &Connection, result: &Result<()>) {
    match result {
        Ok(()) => connection.close(0u8.into(), b"Session ended"),
        Err(error) => connection.close(
            if LinkLost::is(error) {
                LINK_FAILED
            } else {
                ENDED_WITH_REASON
            }
            .into(),
            close_reason(&format!("{error:#}")).as_bytes(),
        ),
    }
}

/// A reason short enough to fit in the close frame, which has to travel in
/// one packet, cut at a character boundary.
fn close_reason(reason: &str) -> &str {
    const MAX: usize = 400;
    if reason.len() <= MAX {
        return reason;
    }
    let mut end = MAX;
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    &reason[..end]
}

/// Why the shared computer ended this session, when it said, as the error
/// the helper should report.
fn ended_by_host(connection: &Connection) -> Option<anyhow::Error> {
    match connection.close_reason()? {
        iroh::endpoint::ConnectionError::ApplicationClosed(close)
            if close.error_code == ENDED_WITH_REASON.into() =>
        {
            Some(anyhow!(
                "That computer ended the session: {}",
                String::from_utf8_lossy(&close.reason)
            ))
        }
        iroh::endpoint::ConnectionError::ApplicationClosed(close)
            if close.error_code == LINK_FAILED.into() =>
        {
            Some(link_lost(anyhow!(
                "The connection to that computer was lost: {}",
                String::from_utf8_lossy(&close.reason)
            )))
        }
        _ => None,
    }
}

/// A computer's name as a host sent it, fit for a tab: control characters
/// dropped, trimmed, at most 80 characters. `None` when nothing is left.
fn computer_label(name: String) -> Option<String> {
    let clean: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.to_string())
}

#[cfg(test)]
mod relay_tests {
    use super::*;

    #[test]
    fn a_computer_name_is_cleaned_for_a_tab() {
        assert_eq!(
            computer_label("  Front Desk\n".into()),
            Some("Front Desk".into())
        );
        assert_eq!(computer_label("\u{1b}[2J".into()), Some("[2J".into()));
        assert_eq!(computer_label(" \t ".into()), None);
        assert_eq!(computer_label("x".repeat(200)).unwrap().len(), 80);
    }

    /// A host whose whole process stalls longer than the limit, while the
    /// helper's answer arrives and waits for the task that reads the network
    /// to hand it on. Returns whether the wait got the answer.
    fn stalled_host(awake: bool) -> bool {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (arrived, network) = tokio::sync::oneshot::channel::<()>();
            let (handed, answer) = tokio::sync::oneshot::channel::<()>();
            // The network task: the answer is read and handed on a few
            // turns after it arrives, as a QUIC stream's is.
            tokio::spawn(async move {
                let _ = network.await;
                for _ in 0..3 {
                    tokio::task::yield_now().await;
                }
                let _ = handed.send(());
            });
            let limit = Duration::from_secs(1);
            let why = "Helper stopped responding";
            let waiting = tokio::spawn(async move {
                if awake {
                    awake_within(limit, answer, why).await.is_ok()
                } else {
                    within(limit, answer, why).await.is_ok()
                }
            });
            tokio::time::sleep(Duration::from_millis(300)).await;
            // The answer arrives while the only thread is held for 1.5 s,
            // longer than the whole limit.
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                let _ = arrived.send(());
            });
            std::thread::sleep(Duration::from_millis(1500));
            waiting.await.unwrap()
        })
    }

    /// The intermittent "Helper stopped responding" on a busy laptop: a
    /// stall of the host itself counted as the helper's silence.
    #[test]
    fn a_stall_of_the_host_is_not_the_helpers_silence() {
        assert!(
            !stalled_host(false),
            "the plain timeout should show the fault"
        );
        assert!(stalled_host(true), "the stall counted as silence");
    }

    /// With nothing coming, silence is still called on time.
    #[tokio::test]
    async fn silence_is_still_called_on_time() {
        let started = std::time::Instant::now();
        let late = awake_within(
            Duration::from_secs(1),
            std::future::pending::<()>(),
            "Helper stopped responding",
        )
        .await
        .unwrap_err();
        assert_eq!(format!("{late:#}"), "Helper stopped responding");
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(1) && took < Duration::from_millis(1600),
            "{took:?}"
        );
    }

    #[tokio::test]
    async fn a_timeout_is_said_in_plain_words() {
        let late = within(
            Duration::from_millis(1),
            std::future::pending::<()>(),
            "Helper stopped responding",
        )
        .await
        .unwrap_err();
        assert_eq!(format!("{late:#}"), "Helper stopped responding");
    }

    fn options(relay: bool) -> HostOptions {
        HostOptions {
            relay,
            ..HostOptions::default()
        }
    }
    const NOTHING: Reach = Reach {
        relay: false,
        publish: false,
        resolve: false,
        port_mapping: false,
    };

    #[test]
    fn a_helper_dialling_an_address_uses_no_outside_service() {
        for relay in [true, false] {
            assert_eq!(reach(&options(relay), Lookup::Direct), NOTHING);
        }
        let mut custom = options(true);
        custom.relay_url = Some("https://relay.example".into());
        assert_eq!(reach(&custom, Lookup::Direct), NOTHING);
    }

    #[test]
    fn with_relays_off_nothing_goes_to_the_directory() {
        for lookup in [Lookup::Off, Lookup::Publish, Lookup::Resolve] {
            let r = reach(&options(false), lookup);
            assert!(!r.relay && !r.publish && !r.resolve, "{lookup:?}");
        }
    }

    #[test]
    fn with_relays_on_each_side_uses_what_it_did_before() {
        // An attended session: relays, and no directory, the invitation
        // carries the address.
        assert_eq!(
            reach(&options(true), Lookup::Off),
            Reach {
                relay: true,
                port_mapping: true,
                ..NOTHING
            }
        );
        // An unattended machine: published, so it can be found by ID.
        assert_eq!(
            reach(&options(true), Lookup::Publish),
            Reach {
                relay: true,
                publish: true,
                resolve: true,
                port_mapping: true,
            }
        );
        // A helper finding a machine by ID: looks up, publishes nothing.
        assert_eq!(
            reach(&options(true), Lookup::Resolve),
            Reach {
                relay: true,
                resolve: true,
                port_mapping: true,
                ..NOTHING
            }
        );
        // Held to one private interface: no port mapping either.
        let private = HostOptions {
            relay: false,
            relay_url: None,
            bind_ip: Some("10.0.0.2".parse().unwrap()),
        };
        assert_eq!(reach(&private, Lookup::Off), NOTHING);
    }

    /// The endpoint bound for a direct dial carries no relay, so nothing it
    /// does can reach one.
    #[tokio::test]
    async fn a_direct_endpoint_has_no_relay() -> Result<()> {
        let endpoint = endpoint_with(&options(true), None, Lookup::Direct).await?;
        assert!(endpoint.addr().relay_urls().next().is_none());
        assert!(
            tokio::time::timeout(Duration::from_millis(500), endpoint.online())
                .await
                .is_err(),
            "a direct endpoint went online, which needs a relay"
        );
        endpoint.close().await;
        Ok(())
    }

    #[test]
    fn relay_urls_reject_other_protocols_and_embedded_secrets() {
        for bad in [
            "turn:relay.example",
            "ftp://relay.example",
            "https://user:secret@relay.example",
            "https://relay.example?token=secret",
            "https://relay.example/#secret",
        ] {
            assert!(parse_relay_url(bad).is_err());
        }
        assert!(parse_relay_url("https://relay.example").is_ok());
        assert!(parse_relay_url("http://127.0.0.1:3340").is_ok());
    }

    #[tokio::test]
    async fn private_host_advertises_only_bound_address_and_disables_helper_relay() -> Result<()> {
        let ip = "127.0.0.1".parse()?;
        let endpoint = endpoint(&HostOptions {
            relay: false,
            relay_url: None,
            bind_ip: Some(ip),
        })
        .await?;
        let _guard = EndpointGuard(endpoint.clone());
        let address = endpoint.addr();
        ensure!(
            address.relay_urls().next().is_none(),
            "Private host advertised a relay"
        );
        let ips: Vec<_> = address.ip_addrs().collect();
        ensure!(
            !ips.is_empty() && ips.iter().all(|addr| addr.ip() == ip),
            "Private host advertised another interface"
        );
        let invitation = Invitation {
            version: 1,
            address,
            secret: [0; 32],
            expires: wire::now() + 60,
        };
        let viewer = viewer_network_options(&invitation, HostOptions::default());
        ensure!(
            !viewer.relay && viewer.relay_url.is_none(),
            "Private ticket enabled helper relay"
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "contacts public n0 relays; run explicitly"]
    async fn public_relay_carries_a_frame_without_direct_ip_transport() -> Result<()> {
        tokio::time::timeout(Duration::from_secs(45), async {
            let host = Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Default)
                .clear_ip_transports()
                .alpns(vec![wire::ALPN.to_vec()])
                .bind()
                .await?;
            let _host_guard = EndpointGuard(host.clone());
            let viewer = Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Default)
                .clear_ip_transports()
                .bind()
                .await?;
            let _viewer_guard = EndpointGuard(viewer.clone());
            host.online().await;
            viewer.online().await;
            let address = host.addr();
            ensure!(
                address.ip_addrs().next().is_none(),
                "Test must not use a direct address"
            );
            let (sender, receiver) = tokio::try_join!(
                async {
                    viewer
                        .connect(address, wire::ALPN)
                        .await
                        .map_err(anyhow::Error::from)
                },
                async {
                    host.accept()
                        .await
                        .context("Listener closed")?
                        .await
                        .map_err(anyhow::Error::from)
                },
            )?;
            let _sender_guard = Close(sender.clone());
            let _receiver_guard = Close(receiver.clone());
            let expected = Frame {
                width: 2,
                height: 1,
                rgba: vec![12, 34, 56, 255, 7, 8, 9, 255],
            };
            let encoded = expected.encode()?;
            let ((), frame) = tokio::try_join!(
                async {
                    let mut stream = sender.open_uni().await?;
                    stream.write_all(&encoded).await?;
                    stream.finish()?;
                    stream.stopped().await?;
                    Ok::<(), anyhow::Error>(())
                },
                async {
                    let mut stream = receiver.accept_uni().await?;
                    Frame::decode(&stream.read_to_end(wire::MAX_FRAME).await?)
                },
            )?;
            ensure!(frame.rgba == expected.rgba, "Relay corrupted the screen");
            ensure!(
                route_snapshot(&sender).0 == Route::Relay,
                "Expected observed relay route"
            );
            Ok::<(), anyhow::Error>(())
        })
        .await
        .context("Public relay test timed out")?
    }

    /// A computer that drops a knock without a word, as one still starting
    /// up does when the knock takes too long to read, left the helper a dead
    /// window, because QUIC closes such a connection with code 0 just as a
    /// person ending the session does. Only a close that says why is one.
    #[tokio::test]
    async fn a_connection_dropped_without_a_reason_is_a_lost_link() -> Result<()> {
        if cfg!(windows) {
            return Ok(());
        }
        tokio::time::timeout(Duration::from_secs(30), async {
            let host = endpoint(&HostOptions {
                relay: false,
                relay_url: None,
                bind_ip: Some("127.0.0.1".parse()?),
            })
            .await?;
            let _guard = EndpointGuard(host.clone());
            let address = host.addr();
            let silent = tokio::spawn(async move {
                let connection = host.accept().await.context("Listener closed")?.await?;
                let (_send, mut recv) = connection.accept_bi().await?;
                let _knock: Message = wire::read(&mut recv).await?;
                drop(connection);
                // Keep the endpoint up, so only the connection goes.
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok::<_, anyhow::Error>(())
            });
            let mut visit = crate::unattended::connect_to(
                Ok(address),
                "Helper".into(),
                None,
                iroh::SecretKey::generate(),
                HostOptions {
                    relay: false,
                    relay_url: None,
                    bind_ip: None,
                },
            );
            let ended = loop {
                match visit.events.recv().await {
                    Some(Event::Finished(result)) => break result,
                    Some(_) => {}
                    None => bail!("the helper's session went quiet"),
                }
            };
            silent.abort();
            let ended = ended.err().context("the session should have failed")?;
            ensure!(LinkLost::is(&ended), "{ended:#}");
            Ok(())
        })
        .await
        .context("timed out")?
    }
}

#[cfg(test)]
mod answer_tests {
    use super::*;

    // The clock is paused in these tests, and only tokio's moves.

    /// A helper that stops acknowledging ends the wait after the deadline
    /// rather than leaving the host waiting for good, and one that answers
    /// in time is waited for.
    #[tokio::test(start_paused = true)]
    async fn a_helper_that_stops_answering_is_given_up_on() {
        let (tx, mut rx) = watch::channel((0u64, Instant::now()));
        let since = tokio::time::Instant::now().into_std();
        let answered = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            tx.send_replace((5, Instant::now()));
            // Kept open, so only the silence can end the next wait.
            tokio::time::sleep(Duration::from_secs(3600)).await;
            drop(tx);
        });
        assert!(answer(&mut rx, Some(since)).await.unwrap());
        assert_eq!(rx.borrow_and_update().0, 5);
        let from = tokio::time::Instant::now();
        let error = answer(&mut rx, Some(tokio::time::Instant::now().into_std()))
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("stopped saying"), "{error:#}");
        let waited = from.elapsed();
        assert!(
            waited >= ACK_DEADLINE && waited < ACK_DEADLINE + Duration::from_secs(1),
            "{waited:?}"
        );
        answered.abort();
    }

    /// The silence counts from when the helper last answered, not from when
    /// the host began to wait: a host that has waited most of the deadline
    /// already does not wait a whole one more.
    #[tokio::test(start_paused = true)]
    async fn the_deadline_counts_from_the_last_answer() {
        let (_tx, mut rx) = watch::channel((0u64, Instant::now()));
        let since = tokio::time::Instant::now().into_std();
        tokio::time::sleep(ACK_DEADLINE - Duration::from_secs(2)).await;
        let from = tokio::time::Instant::now();
        assert!(answer(&mut rx, Some(since)).await.is_err());
        assert!(from.elapsed() <= Duration::from_secs(2));
    }

    /// A session that is ending is not an error here.
    #[tokio::test(start_paused = true)]
    async fn a_closed_channel_is_the_session_ending() {
        let (tx, mut rx) = watch::channel((0u64, Instant::now()));
        drop(tx);
        assert!(
            !answer(&mut rx, Some(tokio::time::Instant::now().into_std()))
                .await
                .unwrap()
        );
    }
}

#[cfg(test)]
mod capture_thread_tests {
    use super::*;

    /// How long each capture takes, as a changed screen on the Windows
    /// laptop did.
    const SLOW: Duration = Duration::from_millis(60);

    fn picture(n: u8) -> Frame {
        Frame {
            width: 2,
            height: 2,
            rgba: vec![n; 16],
        }
    }

    /// A capture that is slow and changes every time.
    struct Slow(u8);
    impl crate::Capture for Slow {
        fn capture_changed(&mut self) -> Result<Option<Frame>> {
            std::thread::sleep(SLOW);
            self.0 = self.0.wrapping_add(1);
            Ok(Some(picture(self.0)))
        }
    }

    /// A desktop that notes when input reached it, and whose capture, on
    /// its own thread or not, takes [`SLOW`].
    struct Desk {
        seen: Arc<Mutex<Vec<Instant>>>,
        threaded: bool,
        failing: bool,
        n: u8,
    }
    impl Desktop for Desk {
        fn capture(&mut self) -> Result<Frame> {
            std::thread::sleep(SLOW);
            Ok(picture(1))
        }
        fn capture_changed(&mut self) -> Result<Option<Frame>> {
            std::thread::sleep(SLOW);
            self.n = self.n.wrapping_add(1);
            Ok(Some(picture(self.n)))
        }
        fn input(&mut self, _input: Input) -> Result<()> {
            self.seen.lock().unwrap().push(Instant::now());
            Ok(())
        }
        fn release(&mut self) {}
        fn capture_thread(&mut self) -> Option<crate::CaptureMaker> {
            if !self.threaded {
                return None;
            }
            let failing = self.failing;
            Some(Box::new(move || {
                anyhow::ensure!(!failing, "no screen here");
                Ok(Box::new(Slow(0)) as Box<dyn crate::Capture>)
            }))
        }
    }

    /// Clicks sent 7 ms apart while the screen keeps changing: the worst
    /// wait between a click being sent and reaching the desktop, and the
    /// screens handed on meanwhile.
    fn run(threaded: bool) -> (Duration, usize) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (input_tx, input_rx) = mpsc::channel(128);
        let (_permission_tx, permission_rx) = watch::channel(Permission {
            allowed: true,
            generation: 0,
        });
        let (screens_tx, mut screens_rx) = watch::channel(None);
        let (encoders_tx, _encoders_rx) = oneshot::channel();
        let (opened_tx, _opened_rx) = oneshot::channel();
        let cancel = CancellationToken::new();
        let worker = std::thread::spawn({
            let seen = seen.clone();
            let cancel = cancel.clone();
            move || {
                desktop_loop(
                    move || {
                        Ok(Box::new(Desk {
                            seen,
                            threaded,
                            failing: false,
                            n: 0,
                        }) as Box<dyn Desktop>)
                    },
                    input_rx,
                    permission_rx,
                    screens_tx,
                    encoders_tx,
                    opened_tx,
                    Arc::new(Mutex::new(Some(Vec::new()))),
                    Switch::new(
                        watch::channel(DesktopKind::Normal).0,
                        Arc::new(AtomicBool::new(false)),
                    ),
                    None,
                    InputWatch::new(watch::channel(None).0),
                    None,
                    cancel,
                )
            }
        });
        std::thread::sleep(Duration::from_millis(200));
        let mut sent = Vec::new();
        let mut screens = 0;
        for _ in 0..30 {
            sent.push(Instant::now());
            input_tx
                .try_send((
                    0,
                    ToDesktop::Input(Input::Button {
                        button: crate::Button::Left,
                        down: true,
                    }),
                ))
                .unwrap();
            std::thread::sleep(Duration::from_millis(7));
            if screens_rx.has_changed().unwrap_or(false) {
                screens_rx.borrow_and_update();
                screens += 1;
            }
        }
        std::thread::sleep(Duration::from_millis(150));
        cancel.cancel();
        worker.join().unwrap().unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), sent.len(), "every click arrives");
        let worst = sent
            .iter()
            .zip(seen.iter())
            .map(|(s, r)| r.saturating_duration_since(*s))
            .max()
            .unwrap();
        (worst, screens)
    }

    /// With capture on the desktop's thread a click waits behind a capture
    /// in progress; with capture on its own it does not, and screens still
    /// come.
    #[test]
    fn input_does_not_wait_behind_a_slow_capture() {
        let (alone, screens) = run(true);
        assert!(alone < Duration::from_millis(25), "worst wait {alone:?}");
        assert!(screens >= 2, "{screens} screens");
        let (shared, _) = run(false);
        assert!(shared >= Duration::from_millis(40), "worst wait {shared:?}");
    }

    /// A capture thread that cannot start ends the desktop loop with why.
    #[test]
    fn a_capture_thread_that_fails_ends_the_session() {
        let (_input_tx, input_rx) = mpsc::channel(8);
        let (_permission_tx, permission_rx) = watch::channel(Permission {
            allowed: true,
            generation: 0,
        });
        let (screens_tx, _screens_rx) = watch::channel(None);
        let (encoders_tx, _encoders_rx) = oneshot::channel();
        let (opened_tx, _opened_rx) = oneshot::channel();
        let ended = desktop_loop(
            || {
                Ok(Box::new(Desk {
                    seen: Arc::default(),
                    threaded: true,
                    failing: true,
                    n: 0,
                }) as Box<dyn Desktop>)
            },
            input_rx,
            permission_rx,
            screens_tx,
            encoders_tx,
            opened_tx,
            Arc::new(Mutex::new(Some(Vec::new()))),
            Switch::new(
                watch::channel(DesktopKind::Normal).0,
                Arc::new(AtomicBool::new(false)),
            ),
            None,
            InputWatch::new(watch::channel(None).0),
            None,
            CancellationToken::new(),
        );
        let error = ended.unwrap_err();
        assert!(format!("{error:#}").contains("no screen here"), "{error:#}");
    }
}

#[cfg(test)]
mod typing_tests {
    use super::*;
    use crate::Key;

    /// A desktop that notes when each input reached it and wants 30 ms after
    /// each typed character.
    struct Typist(Arc<Mutex<Vec<(Instant, Input)>>>);
    impl Desktop for Typist {
        fn capture(&mut self) -> Result<Frame> {
            Ok(Frame {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
            })
        }
        fn input(&mut self, input: Input) -> Result<()> {
            self.0.lock().unwrap().push((Instant::now(), input));
            Ok(())
        }
        fn text_gap(&self, _text: &str) -> Duration {
            GAP
        }
        fn release(&mut self) {}
    }
    const GAP: Duration = Duration::from_millis(30);

    /// Input piles up while a screen is captured and reached the desktop in
    /// one burst, so a Windows program that reads a typed character late
    /// wrote "0123" as "3333". Each character now waits for the desktop's
    /// gap after the one before, text sent as one string is typed a
    /// character at a time, and a key sent after the text stays behind it.
    #[test]
    fn typed_characters_reach_the_desktop_apart_and_in_order() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (input_tx, input_rx) = mpsc::channel(128);
        let (_permission_tx, permission_rx) = watch::channel(Permission {
            allowed: true,
            generation: 0,
        });
        let (screens_tx, _screens_rx) = watch::channel(None);
        let (encoders_tx, _encoders_rx) = oneshot::channel();
        let (opened_tx, _opened_rx) = oneshot::channel();
        let cancel = CancellationToken::new();
        // All of it is waiting before the desktop looks, as after a capture.
        for c in ["0", "1", "2"] {
            input_tx
                .try_send((0, ToDesktop::Input(Input::Text(c.into()))))
                .unwrap();
        }
        input_tx
            .try_send((0, ToDesktop::Input(Input::Text("3é".into()))))
            .unwrap();
        input_tx
            .try_send((
                0,
                ToDesktop::Input(Input::Key {
                    key: Key::Enter,
                    down: true,
                }),
            ))
            .unwrap();
        let worker = std::thread::spawn({
            let seen = seen.clone();
            let cancel = cancel.clone();
            move || {
                desktop_loop(
                    move || Ok(Box::new(Typist(seen)) as Box<dyn Desktop>),
                    input_rx,
                    permission_rx,
                    screens_tx,
                    encoders_tx,
                    opened_tx,
                    Arc::new(Mutex::new(Some(Vec::new()))),
                    Switch::new(
                        watch::channel(DesktopKind::Normal).0,
                        Arc::new(AtomicBool::new(false)),
                    ),
                    None,
                    InputWatch::new(watch::channel(None).0),
                    None,
                    cancel,
                )
            }
        });
        let started = Instant::now();
        while seen.lock().unwrap().len() < 6 && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        cancel.cancel();
        worker.join().unwrap().unwrap();
        let seen = seen.lock().unwrap();
        let got: Vec<String> = seen
            .iter()
            .map(|(_, input)| match input {
                Input::Text(text) => text.clone(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            got,
            ["0", "1", "2", "3", "é", "Key { key: Enter, down: true }"]
        );
        for pair in seen.windows(2) {
            let apart = pair[1].0 - pair[0].0;
            assert!(
                apart >= GAP,
                "{:?} then {:?} only {apart:?} apart",
                pair[0].1,
                pair[1].1
            );
        }
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;
    use crate::{Button, Key};

    #[test]
    fn a_run_of_failures_is_told_once_and_its_end_once() {
        let (told, mut heard) = watch::channel(None);
        let mut watch = InputWatch::new(told);
        let locked = anyhow::Error::new(InputUnavailable {
            trouble: InputTrouble::LockScreen,
            reason: "failed creating event source".into(),
        });
        // Working input says nothing.
        watch.worked();
        assert!(!heard.has_changed().unwrap());
        watch.failed(&locked);
        assert!(heard.has_changed().unwrap());
        assert_eq!(
            *heard.borrow_and_update(),
            Some(HostNotice::InputUnavailable {
                trouble: InputTrouble::LockScreen,
                reason: "failed creating event source".into(),
            })
        );
        // The same failure again, for every event dropped: nothing more.
        for _ in 0..50 {
            watch.failed(&locked);
        }
        assert!(!heard.has_changed().unwrap());
        // A different reason is told.
        watch.failed(&anyhow!("the portal session closed"));
        assert_eq!(
            *heard.borrow_and_update(),
            Some(HostNotice::InputUnavailable {
                trouble: InputTrouble::Other,
                reason: "the portal session closed".into(),
            })
        );
        watch.worked();
        assert_eq!(*heard.borrow_and_update(), Some(HostNotice::InputBack));
        watch.worked();
        assert!(!heard.has_changed().unwrap());
    }

    #[test]
    fn input_after_the_session_ended_says_why_it_ended() {
        let (session, worker) = channels();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime
            .block_on(worker.emit(Event::Finished(Err(anyhow!(
                "That computer ended the session: no connection could be established"
            )))))
            .unwrap();
        drop(worker);
        let error = session
            .input(Input::Key {
                key: Key::Enter,
                down: true,
            })
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "That computer ended the session: no connection could be established"
        );
        // A move is no different once the session is over.
        let error = session.input(Input::Move { x: 0.5, y: 0.5 }).unwrap_err();
        assert!(!error.to_string().contains("full"), "{error}");
    }

    #[test]
    fn input_after_a_session_that_ended_quietly_says_it_has_ended() {
        let (session, worker) = channels();
        drop(worker);
        let error = session.input(Input::Release).unwrap_err().to_string();
        assert_eq!(error, ENDED);
    }

    #[test]
    fn a_full_queue_of_clicks_still_stops_the_session() {
        let (session, _worker) = channels();
        let click = Input::Button {
            button: Button::Left,
            down: true,
        };
        let mut result = Ok(());
        for _ in 0..200 {
            result = session.input(click.clone());
            if result.is_err() {
                break;
            }
        }
        assert_eq!(result.unwrap_err().to_string(), INPUT_FULL);
        assert!(session.cancel.is_cancelled());
        // Moves are dropped quietly when it is full.
        let (session, _worker) = channels();
        for _ in 0..200 {
            session.input(Input::Move { x: 0.1, y: 0.1 }).unwrap();
        }
    }
}

#[cfg(test)]
mod switch_tests {
    use super::*;

    #[test]
    fn a_switch_is_told_at_once_and_cuts_the_next_screen_only() {
        let (told, mut heard) = watch::channel(DesktopKind::Normal);
        let switched = Arc::new(AtomicBool::new(false));
        let mut switch = Switch::new(told, switched.clone());
        // Nothing changes while the desktop stays where it is.
        switch.look(DesktopKind::Normal);
        switch.produced();
        assert!(!heard.has_changed().unwrap());
        assert!(!switched.load(Ordering::Acquire));
        // A UAC prompt: the helper hears of it before any screen of it.
        switch.look(DesktopKind::Secure);
        assert_eq!(*heard.borrow_and_update(), DesktopKind::Secure);
        assert!(!switched.load(Ordering::Acquire));
        // Asked again with no screen yet, as while the prompt is drawn.
        switch.look(DesktopKind::Secure);
        assert!(!heard.has_changed().unwrap());
        // Its first screen is a cut, and only that one.
        switch.produced();
        assert!(switched.swap(false, Ordering::AcqRel));
        switch.produced();
        assert!(!switched.load(Ordering::Acquire));
        // Back to the person's desktop: told, and its first screen cut too.
        switch.look(DesktopKind::Normal);
        assert_eq!(*heard.borrow_and_update(), DesktopKind::Normal);
        switch.produced();
        assert!(switched.load(Ordering::Acquire));
    }
}
