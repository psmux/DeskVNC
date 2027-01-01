#![forbid(unsafe_code)]

use anyhow::{anyhow, bail, ensure, Result};
use boundary_session::{
    direct,
    tools::{Client, Reply, Request},
    unattended::{self, SecretKey},
    Abilities, Button, ClipboardRights, Event, HostOptions, Input, Invitation, Key, LinkLost,
    Route, Session, Update,
};
use parking_lot::Mutex;
use remote_core::{
    reconnect::STABLE_UPTIME, ClientCommand, ConnectOptions, DecodedRect, OptionsMismatch,
    ProtocolDriver, ProtocolKind, ReconnectPolicy, Rect, RectPayload, SessionEvent, SessionHandle,
    SessionState,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

mod sound;

/// What this helper says it can do: send commands and files for the agent
/// plane, draw H.264, which the window decodes with WebCodecs, and carry
/// clipboard text both ways, which the window and the agent plane use as
/// they do a VNC server's cut text.
///
/// Not H.264 on Linux. WebKitGTK hands WebCodecs to the GPU's video decoder
/// and offers no way to ask for software, and on an older AMD card running
/// the radeon driver that decoder locked the GPU and reset the machine. A
/// Linux helper gets tiles, which are slower while the screen moves and
/// never reach the decoder.
///
/// `video_area` is whether the window stretches a picture of video into the
/// part of the screen it covers ([`boundary_session::VideoUnit::area`]).
fn abilities(video_area: bool) -> Abilities {
    let video = !cfg!(target_os = "linux");
    Abilities {
        tools: true,
        video,
        video_area: video && video_area,
        clipboard: true,
        notices: true,
        desktop: true,
        displays: true,
    }
}
struct Pending {
    ticket: String,
    helper: String,
    created: Instant,
}
/// Told when a person being helped lets this helper come back any time:
/// the machine's ID and its name, to save in the Library.
pub type OnPaired = std::sync::Arc<dyn Fn(String, String) + Send + Sync>;
/// The tools client of every live session whose host serves them, by
/// session ID.
type Registry = std::sync::Arc<Mutex<HashMap<String, Client>>>;
#[derive(Default)]
pub struct BoundaryDriver {
    pending: std::sync::Arc<Mutex<HashMap<String, Pending>>>,
    identity: std::sync::Arc<Mutex<Option<SecretKey>>>,
    paired: std::sync::Arc<Mutex<Option<OnPaired>>>,
    tools: Registry,
    never_relay: std::sync::Arc<std::sync::atomic::AtomicBool>,
    video_area: std::sync::Arc<std::sync::atomic::AtomicBool>,
    book: Book,
    sound: sound::Registry,
    displays: DisplayRegistry,
}
/// The display last asked for in each session.
type DisplayRegistry =
    std::sync::Arc<Mutex<HashMap<String, tokio::sync::watch::Sender<Option<u32>>>>>;
/// Where each computer last answered directly, shared by the sessions.
type Book = std::sync::Arc<Mutex<Option<direct::Book>>>;
impl BoundaryDriver {
    /// Never use relays: no session started after this contacts a relay or
    /// the address directory. A computer known only by its ID is then
    /// reached at the address it last answered on directly, or not at all.
    pub fn set_never_relay(&self, on: bool) {
        self.never_relay
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn never_relay(&self) -> bool {
        self.never_relay.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Take pictures of video that cover only part of the screen, or that
    /// are smaller than the part they cover, in every session started after
    /// this. Only a caller whose window stretches the picture of an H.264
    /// rectangle to fill that rectangle may turn it on. Off by default, so a
    /// window that draws every picture over the whole screen gets only
    /// whole screens.
    pub fn set_video_area(&self, on: bool) {
        self.video_area
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn video_area(&self) -> bool {
        self.video_area.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Keep the address each computer answered on directly in `path`, so a
    /// computer saved by its ID is tried there first next time, with no
    /// relay or directory.
    pub fn set_direct_book(&self, path: &std::path::Path) {
        *self.book.lock() = Some(direct::Book::open(path));
    }
    /// How to send commands and file requests to the computer behind
    /// `session_id`, while that session lasts. `None` when there is no such
    /// session, it has not connected yet, or the computer's DeskVNC Support
    /// is too old to serve them. Whether the person there allows them is
    /// [`Client::allowed`], and the computer checks again on every request.
    pub fn tools(&self, session_id: &str) -> Option<Client> {
        self.tools.lock().get(session_id).cloned()
    }
    /// This helper's lasting identity. Without it every session uses a fresh
    /// one, so a pairing could never be recognised later.
    pub fn set_identity(&self, key: SecretKey) {
        *self.identity.lock() = Some(key);
    }
    /// What to do when a session tells this helper it was paired.
    pub fn on_paired(&self, paired: OnPaired) {
        *self.paired.lock() = Some(paired);
    }
    /// Register a short lived, single use invitation without putting its secret in window URLs.
    pub fn prepare(&self, ticket: String, helper: String) -> Result<String> {
        Invitation::decode(&ticket)?;
        ensure!(
            !helper.trim().is_empty()
                && helper.len() <= 80
                && !helper.chars().any(char::is_control),
            "Enter a helper name of at most 80 bytes"
        );
        let mut pending = self.pending.lock();
        pending.retain(|_, value| value.created.elapsed() < Duration::from_secs(60));
        ensure!(pending.len() < 32, "Too many pending support connections");
        let id = format!("boundary-{}", uuid::Uuid::new_v4());
        pending.insert(
            id.clone(),
            Pending {
                ticket,
                helper,
                created: Instant::now(),
            },
        );
        drop(pending);
        let expiry_map = self.pending.clone();
        let expiry_id = id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            expiry_map.lock().remove(&expiry_id);
        });
        Ok(id)
    }
    pub fn forget(&self, id: &str) {
        self.pending.lock().remove(id);
    }
    /// Play the sound of the computer behind `session_id`, or mute it.
    /// Every session starts muted, and while muted the computer captures
    /// and sends no sound at all. Kept across reconnects. False when there
    /// is no such session.
    pub fn set_sound(&self, session_id: &str, on: bool) -> bool {
        match self.sound.lock().get(session_id) {
            Some(wanted) => {
                wanted.send_replace(on);
                true
            }
            None => false,
        }
    }
    /// Show another display of the computer behind `session_id`, by the ID
    /// it gave it in [`remote_core::ProtocolEvent::BoundaryDisplays`]. The
    /// next such event says what came of it. Not kept across reconnects,
    /// where the same ID may name another display. False when there is no
    /// such session.
    pub fn show_display(&self, session_id: &str, display: u32) -> bool {
        match self.displays.lock().get(session_id) {
            Some(wanted) => {
                wanted.send_replace(Some(display));
                true
            }
            None => false,
        }
    }
}
impl ProtocolDriver for BoundaryDriver {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Boundary
    }
    fn spawn(
        &self,
        id: String,
        options: ConnectOptions,
        events: mpsc::Sender<SessionEvent>,
    ) -> std::result::Result<SessionHandle, OptionsMismatch> {
        if options.kind() != self.kind() {
            return Err(OptionsMismatch {
                expected: self.kind(),
                actual: options.kind(),
            });
        }
        let pending = self.pending.lock().remove(&options.host);
        // A saved machine is opened by its ID or its address; an invitation
        // by the one use token `prepare` handed out. Only a saved machine can
        // be retried.
        let unattended = pending.is_none()
            && !is_invitation_token(&options.host)
            && unattended::validate_target(&options.host).is_ok();
        // The Library keeps a port beside the address, as it does for VNC.
        let machine = with_port(&options.host, options.port);
        let identity = self.identity.lock().clone();
        let paired = self.paired.lock().clone();
        let registry = self.tools.clone();
        let network = network_options(self.never_relay());
        let abilities = abilities(self.video_area());
        let book = self.book.clone();
        let session_id = id.clone();
        // Muted until the person says otherwise.
        let (wanted, _) = tokio::sync::watch::channel(false);
        self.sound.lock().insert(id.clone(), wanted.clone());
        let sounds = self.sound.clone();
        let (display, _) = tokio::sync::watch::channel(None);
        self.displays.lock().insert(id.clone(), display.clone());
        let displays = self.displays.clone();
        let (commands, mut receiver) = mpsc::channel(128);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        tokio::spawn(async move {
            let mut pending = pending;
            let policy = ReconnectPolicy::default();
            let mut attempts: u32 = 0;
            // Only a computer this session has already reached is connected
            // to again by itself. One that never answered gets the error and
            // the Retry button, as before.
            let mut reached = false;
            let result = loop {
                let mut connected_at: Option<Instant> = None;
                let work = async {
                    let mut session = match pending.take() {
                        Some(pending) => {
                            ensure!(
                                pending.created.elapsed() < Duration::from_secs(60),
                                "Support connection expired before the window opened"
                            );
                            // With tools declared, so the person is asked about
                            // commands and files and an agent can use them once
                            // they say yes. And with video, which the window decodes
                            // in hardware, so a moving screen comes as H.264.
                            boundary_session::viewer_with(
                                pending.ticket,
                                pending.helper,
                                network.clone(),
                                identity.clone(),
                                abilities,
                            )
                        }
                        None if unattended => {
                            let key = identity.clone().ok_or_else(|| anyhow!("This copy of DeskVNC has no helper identity, so it cannot be recognised by a computer it was paired with"))?;
                            let name = options
                                .credentials
                                .username
                                .clone()
                                .filter(|n| !n.trim().is_empty())
                                .unwrap_or_else(helper_name);
                            // A computer saved by its ID goes first to the
                            // address it last answered on directly.
                            let known = book.lock().as_ref().and_then(|b| b.get(&machine));
                            unattended::connect_with(
                                direct::prefer_direct(&machine, known),
                                name,
                                options
                                    .credentials
                                    .password
                                    .clone()
                                    .filter(|p| !p.is_empty()),
                                key,
                                network.clone(),
                                abilities,
                            )
                        }
                        None => bail!(
                            "This support invitation is no longer available. Paste a new invitation in the Library"
                        ),
                    };
                    drive(
                        &mut session,
                        &mut receiver,
                        &events,
                        options.view_only,
                        wanted.subscribe(),
                        display.subscribe(),
                        paired.clone(),
                        Tools {
                            registry: registry.clone(),
                            session_id: session_id.clone(),
                            // Only a computer that can be dialled again is
                            // worth remembering: an invitation's is gone after.
                            book: unattended.then(|| book.clone()),
                        },
                        &mut connected_at,
                    )
                    .await
                };
                let result = tokio::select! {
                    biased;
                    _ = token.cancelled() => break Ok(()),
                    result = work => result,
                };
                registry.lock().remove(&session_id);
                if let Some(at) = connected_at {
                    reached = true;
                    // A connection that held proves the link works, so the
                    // next drop is retried at once rather than after the
                    // longest wait (see `STABLE_UPTIME`).
                    if at.elapsed() >= STABLE_UPTIME {
                        attempts = 0;
                    }
                }
                let error = match result {
                    Err(error) if unattended && reached && LinkLost::is(&error) => error,
                    other => break other,
                };
                tracing::info!(session = %session_id, attempt = attempts + 1, error = %format!("{error:#}"), "boundary link lost, connecting again");
                // The rights went with the link. The computer says them again
                // once it is back, and one that comes back older never does.
                let _ = clipboard_rights(&events, ClipboardRights::default()).await;
                // So did its displays, whose IDs may name others next time.
                let _ = emit(&events, displays_event(None)).await;
                attempts += 1;
                if policy.max_attempts.is_some_and(|max| attempts > max) {
                    break Err(error);
                }
                let delay = policy.delay_for(attempts, jitter());
                let reconnecting = SessionEvent::StateChanged(SessionState::Reconnecting {
                    attempt: attempts,
                    next_retry_ms: delay.as_millis() as u64,
                    reason: error.to_string(),
                });
                if events.send(reconnecting).await.is_err() {
                    return;
                }
                match wait(delay, &mut receiver, &token).await {
                    Wait::Elapsed => {}
                    Wait::Now => attempts = 0,
                    Wait::Stop => break Ok(()),
                }
            };
            sounds.lock().remove(&session_id);
            displays.lock().remove(&session_id);
            let reason = match result {
                Ok(()) => "Support session ended".into(),
                Err(error) => {
                    tracing::info!(session = %session_id, lost = LinkLost::is(&error), error = %format!("{error:#}"), "boundary session stopped");
                    error.to_string()
                }
            };
            let _ = events
                .send(SessionEvent::StateChanged(SessionState::Disconnected {
                    reason,
                    can_retry: unattended,
                    symbol: None,
                }))
                .await;
        });
        Ok(SessionHandle {
            id,
            kind: ProtocolKind::Boundary,
            commands,
            cancel,
        })
    }
}
/// The network options every session starts with. Never use relays turns
/// relays off, and with them the address directory.
fn network_options(never_relay: bool) -> HostOptions {
    HostOptions {
        relay: !never_relay,
        ..HostOptions::default()
    }
}
/// A small random fraction for the backoff's jitter. Spreading retries out
/// only needs them to differ, so the clock's low bits do.
fn jitter() -> f64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    f64::from(nanos % 1000) / 1000.0
}

enum Wait {
    Elapsed,
    Now,
    Stop,
}

/// Wait before connecting again, still answering the window: Disconnect stops
/// for good and Reconnect now goes at once. Anything else meant for a live
/// session has nothing to act on yet and is dropped.
async fn wait(
    delay: Duration,
    commands: &mut mpsc::Receiver<ClientCommand>,
    cancel: &CancellationToken,
) -> Wait {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Wait::Stop,
            _ = &mut sleep => return Wait::Elapsed,
            command = commands.recv() => match command {
                None | Some(ClientCommand::Disconnect) | Some(ClientCommand::CancelCredentials) => return Wait::Stop,
                Some(ClientCommand::ReconnectNow) => return Wait::Now,
                Some(_) => {}
            },
        }
    }
}
async fn emit(events: &mpsc::Sender<SessionEvent>, event: SessionEvent) -> Result<()> {
    events
        .send(event)
        .await
        .map_err(|_| anyhow!("Session window closed"))
}
/// Tell the window and the agent plane what the computer lets this helper
/// do with its clipboard.
async fn clipboard_rights(
    events: &mpsc::Sender<SessionEvent>,
    rights: ClipboardRights,
) -> Result<()> {
    emit(
        events,
        SessionEvent::Protocol(remote_core::ProtocolEvent::BoundaryClipboard {
            write: rights.write,
            read: rights.read,
        }),
    )
    .await
}
async fn permission(events: &mpsc::Sender<SessionEvent>, allowed: bool, tools: bool) -> Result<()> {
    emit(
        events,
        SessionEvent::Protocol(remote_core::ProtocolEvent::Boundary {
            control: allowed,
            tools,
        }),
    )
    .await
}
/// Said when the person at the computer has not allowed commands and files.
pub const NOT_ALLOWED: &str = "the person at that computer has not allowed commands and files for this session. Ask them to tick Allow the helper's tools to run commands and copy files in DeskVNC Support, or, for an unattended computer, to allow it for this helper under Settings, Unattended access. Nothing ran";
/// Said when the computer's support app predates commands and files.
pub const TOO_OLD: &str = "that computer's DeskVNC Support is older than commands and files over Boundary, so it cannot run a command. Ask them to update it from the latest release. Nothing ran";
/// Where this session's tools client is published, and taken back from.
struct Tools {
    registry: Registry,
    session_id: String,
    /// Where a computer that answered directly is noted, for an unattended
    /// session only.
    book: Option<Book>,
}
impl Drop for Tools {
    fn drop(&mut self) {
        self.registry.lock().remove(&self.session_id);
    }
}

/// Run one command on the computer, and answer the intent with what running
/// it produced. Spawned, so a long command never holds up the screen.
///
/// Nothing here invents a status. A command the computer refused or could
/// not start is a refusal, because nothing ran. A link lost after the
/// request went out is a served answer saying so, because the command may
/// well have run.
fn exec(
    client: Client,
    intent: remote_core::intent::AgentIntent,
    events: mpsc::Sender<SessionEvent>,
) {
    use remote_core::intent::{
        CommandExit, CommandRun, Dropped, ExitTier, IntentKind, ServedAnswer, Truncation,
        Unanswered,
    };
    tokio::spawn(async move {
        let IntentKind::Exec { spec } = &intent.kind else {
            return;
        };
        let request = Request::Run {
            command: spec.command.clone(),
            cwd: spec.cwd.clone(),
            env: spec.env.clone(),
            timeout_ms: spec.timeout.as_millis().min(u128::from(u64::MAX)) as u64,
            max_output: spec.max_output_bytes.unwrap_or(0),
        };
        let stdin = spec.stdin.as_deref().unwrap_or_default();
        let started = Instant::now();
        let event = match client
            .call(&request, stdin, spec.timeout + Duration::from_secs(15))
            .await
        {
            Ok((
                Reply::Ran {
                    code,
                    signal,
                    timed_out,
                    stdout,
                    cap,
                    stdout_dropped,
                    stdout_dropped_lines,
                    stderr_dropped,
                    stderr_dropped_lines,
                    duration_ms,
                },
                body,
            )) => {
                let split = (stdout as usize).min(body.len());
                let unanswered = if timed_out {
                    Some(Unanswered::Deadline)
                } else if code.is_none() && signal.is_none() {
                    Some(Unanswered::Tier)
                } else {
                    None
                };
                SessionEvent::AgentServed(intent.serve(ServedAnswer::Ran(CommandRun {
                    status: CommandExit {
                        // The process's own exit status, read by the computer
                        // that ran it, which is what the exec tier means.
                        code: if timed_out { None } else { code },
                        signal: if timed_out { None } else { signal },
                        source: ExitTier::Exec,
                        unanswered,
                    },
                    stdout: body[..split].to_vec().into(),
                    stderr: body[split..].to_vec().into(),
                    dropped: Truncation {
                        cap,
                        stdout: Dropped {
                            bytes: stdout_dropped,
                            lines: stdout_dropped_lines,
                        },
                        stderr: Dropped {
                            bytes: stderr_dropped,
                            lines: stderr_dropped_lines,
                        },
                    },
                    duration: Duration::from_millis(duration_ms),
                })))
            }
            Ok((Reply::Refused(why) | Reply::Failed(why), _)) => {
                SessionEvent::AgentRefused(intent.refuse(why))
            }
            Ok(_) => SessionEvent::AgentRefused(intent.refuse(
                "the computer answered that command with something other than a run, so nothing is reported rather than a guessed status",
            )),
            // The error's own words are not put in stderr: that field is what
            // the far side printed, and these are ours.
            Err(_) => SessionEvent::AgentServed(intent.serve(ServedAnswer::Ran(CommandRun {
                status: CommandExit {
                    code: None,
                    signal: None,
                    source: ExitTier::Exec,
                    unanswered: Some(Unanswered::LinkLost),
                },
                stdout: Vec::new().into(),
                stderr: Vec::new().into(),
                dropped: Truncation {
                    cap: 0,
                    stdout: Dropped::default(),
                    stderr: Dropped::default(),
                },
                duration: started.elapsed(),
            }))),
        };
        let _ = events.send(event).await;
    });
}
/// The name a helper is shown by when none was given: the account name.
/// One of the tokens `prepare` hands out. Once used or expired it must not
/// be taken for a host name and dialled.
fn is_invitation_token(host: &str) -> bool {
    host.strip_prefix("boundary-")
        .is_some_and(|rest| uuid::Uuid::parse_str(rest).is_ok())
}
/// A saved Boundary address with the Library's port added, unless it is an
/// ID, the port is 0, or the address already names one.
fn with_port(host: &str, port: u16) -> String {
    if port == 0 || unattended::validate_machine_id(host).is_ok() {
        return host.to_string();
    }
    let (id, rest) = match host.rsplit_once('@') {
        Some((id, rest)) => (format!("{id}@"), rest),
        None => (String::new(), host),
    };
    match rest.matches(':').count() {
        _ if rest.starts_with('[') => host.to_string(),
        0 => format!("{id}{rest}:{port}"),
        1 => host.to_string(),
        _ => format!("{id}[{rest}]:{port}"),
    }
}
/// What the window is told about the computer's displays. `None` takes back
/// what it was told before.
fn displays_event(now: Option<boundary_session::HostDisplays>) -> SessionEvent {
    let (displays, shown) = now.map_or((Vec::new(), 0), |now| (now.displays, now.shown));
    SessionEvent::Protocol(remote_core::ProtocolEvent::BoundaryDisplays {
        displays: displays
            .into_iter()
            .map(|d| remote_core::HostDisplay {
                id: d.id,
                name: d.name,
                x: d.x,
                y: d.y,
                width: d.width,
                height: d.height,
                primary: d.primary,
            })
            .collect(),
        shown,
    })
}
fn helper_name() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .filter(|n| !n.trim().is_empty() && n.len() <= 80)
        .unwrap_or_else(|| "DeskVNC helper".into())
}
#[allow(clippy::too_many_arguments)]
async fn drive(
    session: &mut Session,
    commands: &mut mpsc::Receiver<ClientCommand>,
    events: &mpsc::Sender<SessionEvent>,
    mut view_only: bool,
    wanted_sound: tokio::sync::watch::Receiver<bool>,
    mut wanted_display: tokio::sync::watch::Receiver<Option<u32>>,
    paired: Option<OnPaired>,
    published: Tools,
    connected_at: &mut Option<Instant>,
) -> Result<()> {
    let book = published.book.clone();
    let mut size = (0u16, 0u16);
    // The route last told to the window, and whether there is a route to
    // watch at all: the watch ends with the session.
    let mut shown_route: Option<(bool, Option<std::net::SocketAddr>)> = None;
    let mut watching_route = true;
    // The whole screen as it stands, for a window or mirror that asks for
    // all of it again: updates after the first carry only what changed.
    let mut current: Option<std::sync::Arc<boundary_session::Frame>> = None;
    let mut video = Video::default();
    let mut input = InputState::default();
    let mut allowed = false;
    let mut tools_allowed = false;
    // Off until the computer says otherwise. One older than clipboard over
    // Boundary never does, and nothing is ever sent to it.
    let mut clipboard = ClipboardRights::default();
    let mut sound = sound::Sound::new(session, wanted_sound);
    emit(events, SessionEvent::StateChanged(SessionState::Connecting)).await?;
    loop {
        tokio::select! {
            () = sound.changed() => sound.apply(session, events).await?,
            Ok(()) = wanted_display.changed() => {
                let wanted = *wanted_display.borrow_and_update();
                if let Some(id) = wanted {
                    // Nothing stays pressed on the display being left.
                    input = InputState::default();
                    session.show_display(id);
                }
            }
            event = session.events.recv() => match event {
                Some(Event::Status(status)) => emit(events, SessionEvent::StateChanged(SessionState::Authenticating { method: status })).await?,
                Some(Event::Connected { control, computer, .. }) => {
                    allowed = control;
                    if let Some(client) = session.tools() {
                        tools_allowed = client.allowed();
                        published.registry.lock().insert(published.session_id.clone(), client);
                    }
                    // The computer's own name, from a host that says; the
                    // window names an older one itself.
                    emit(events, SessionEvent::DesktopName(computer.unwrap_or_else(|| "Boundary support".into()))).await?;
                    permission(events, allowed, tools_allowed).await?;
                    emit(events, SessionEvent::StateChanged(SessionState::Connected)).await?;
                    connected_at.get_or_insert_with(Instant::now);
                }
                Some(Event::Control(control)) => {
                    allowed = control;
                    input = InputState::default();
                    session.input(Input::Release)?;
                    permission(events, allowed, tools_allowed).await?;
                }
                Some(Event::Tools(value)) => {
                    tools_allowed = value;
                    permission(events, allowed, tools_allowed).await?;
                }
                Some(Event::ClipboardRights(rights)) => {
                    clipboard = rights;
                    clipboard_rights(events, clipboard).await?;
                }
                // What the person there copied. The window offers it as a VNC
                // server's cut text, and the agent plane keeps it for
                // clipboard.read.
                Some(Event::ClipboardText(text)) => emit(events, SessionEvent::ClipboardText(text)).await?,
                // Why typing and clicks are not reaching that computer, such
                // as a Mac at its lock screen, and when they do again.
                // Which desktop the screen is on, such as a UAC prompt.
                Some(Event::Notice(boundary_session::HostNotice::Desktop(kind))) => {
                    let secure = kind == boundary_session::DesktopKind::Secure;
                    emit(events, SessionEvent::Protocol(remote_core::ProtocolEvent::BoundaryDesktop { secure })).await?;
                }
                Some(Event::Displays(now)) => emit(events, displays_event(Some(now))).await?,
                Some(Event::Notice(notice)) => emit(events, SessionEvent::Protocol(remote_core::ProtocolEvent::BoundaryInput { trouble: notice.text() })).await?,
                Some(Event::Paired { machine, name }) => {
                    if let Some(paired) = paired.as_ref() { paired(machine, name); }
                }
                Some(Event::Finished(result)) => return result,
                None => return Ok(()),
                _ => {},
            },
            changed = session.connectivity.changed(), if watching_route => {
                if changed.is_err() {
                    watching_route = false;
                    continue;
                }
                let info = session.connectivity.borrow_and_update().clone();
                let direct = match info.route {
                    Some(Route::Direct) => true,
                    Some(Route::Relay) => false,
                    _ => continue,
                };
                let addr = if direct { info.direct_addr } else { None };
                if shown_route != Some((direct, addr)) {
                    shown_route = Some((direct, addr));
                    emit(events, SessionEvent::Protocol(remote_core::ProtocolEvent::BoundaryRoute { direct, addr })).await?;
                }
                if let (true, Some(book), Some(machine), Some(addr)) = (direct, book.as_ref(), info.remote, info.direct_addr) {
                    if let Some(book) = book.lock().as_mut() {
                        if book.remember(machine, addr) {
                            tracing::info!(%machine, %addr, "boundary computer answered directly, remembered for next time");
                        }
                    }
                }
            },
            frame = session.frames.changed() => {
                if frame.is_err() {
                    // The session has ended and dropped its screens. Why it
                    // ended is in its last event, and that decides whether
                    // to connect again: returning this error instead said
                    // only "channel closed", and a link that had died was
                    // given up on.
                    while let Some(event) = session.events.recv().await {
                        if let Event::Finished(result) = event {
                            return result;
                        }
                    }
                    return Ok(());
                }
                for update in session.updates() {
                    match update {
                        Update::Screen { frame, rects: changed } => {
                            current = Some(frame.clone());
                            let current = (frame.width as u16, frame.height as u16);
                            let resized = size != current;
                            if resized {
                                size = current;
                                // The window starts its decoders again at a new size.
                                video.started = false;
                                emit(events, SessionEvent::DesktopResize { width: size.0, height: size.1 }).await?;
                            }
                            let whole = Rect { x: 0, y: 0, width: size.0, height: size.1 };
                            // Only what changed goes on to the window: a pointer
                            // moving is a few tiles, not the 9 MB of a whole screen.
                            let (rects, damage) = match changed.filter(|_| !resized) {
                                Some(changed) => {
                                    let rects: Vec<DecodedRect> = changed.iter().map(|r| crop(&frame, r)).collect();
                                    let damage = rects.iter().skip(1).fold(rects[0].rect, |u, r| u.union(&r.rect));
                                    (rects, damage)
                                }
                                None => (vec![DecodedRect { rect: whole, payload: RectPayload::Rgba(frame.rgba.clone()) }], whole),
                            };
                            // A whole screen of tiles covers whatever video drew.
                            // The box around the tiles is no test of that: after
                            // video the computer sends only the tiles video got
                            // wrong, and two in opposite corners span the whole
                            // screen while covering almost none of it. Taking
                            // that as whole let the next Refresh paint the screen
                            // from before the video over the window and the mirror.
                            if covers(rects.iter().map(|r| r.rect), whole) {
                                video.stale = false;
                            }
                            emit(events, SessionEvent::FramebufferUpdate { rects, damage }).await?;
                        }
                        // Video for part of the screen goes onto the screen
                        // the window has, stretched to fill its part: the
                        // host sends it only onto a screen of that size.
                        Update::Video(unit) if unit.area.is_some() => {
                            sound.video(unit.captured);
                            let rect = video.rect(unit, size, false);
                            let damage = rect.rect;
                            emit(events, SessionEvent::FramebufferUpdate { rects: vec![rect], damage }).await?;
                        }
                        Update::Video(unit) => {
                            sound.video(unit.captured);
                            let unit_size = (unit.width as u16, unit.height as u16);
                            let resized = size != unit_size;
                            if resized {
                                size = unit_size;
                                emit(events, SessionEvent::DesktopResize { width: size.0, height: size.1 }).await?;
                            }
                            let rect = video.rect(unit, size, resized);
                            let damage = rect.rect;
                            emit(events, SessionEvent::FramebufferUpdate { rects: vec![rect], damage }).await?;
                        }
                    }
                }
            },
            command = commands.recv() => match command {
                None | Some(ClientCommand::Disconnect) | Some(ClientCommand::CancelCredentials) => return Ok(()),
                Some(ClientCommand::SetViewOnly(value)) => {
                    view_only = value;
                    input = InputState::default();
                    session.input(Input::Release)?;
                }
                Some(ClientCommand::Refresh) if video.stale => {
                    // The window shows video that `current` never saw, so
                    // sending it would put an older screen over a newer one.
                    // The computer sends the whole screen as tiles instead,
                    // which also gives the agent's mirror real pixels.
                    session.refresh();
                }
                Some(ClientCommand::Refresh) => {
                    if let Some(frame) = &current {
                        let whole = Rect { x: 0, y: 0, width: size.0, height: size.1 };
                        emit(events, SessionEvent::FramebufferUpdate { rects: vec![DecodedRect { rect: whole, payload: RectPayload::Rgba(frame.rgba.clone()) }], damage: whole }).await?;
                    }
                }
                Some(ClientCommand::ReleaseAllKeys) => { input = InputState::default(); session.input(Input::Release)?; }
                // Put text on the computer's clipboard, only while it takes
                // it. A refusal or a text too large is logged and the session
                // goes on: nothing here may end a support session over a paste.
                Some(ClientCommand::ClipboardText(text)) if clipboard.write && !view_only => {
                    if let Err(error) = session.send_clipboard(text) {
                        tracing::info!(error = %format!("{error:#}"), "boundary clipboard text not sent");
                    }
                }
                Some(ClientCommand::ClipboardText(text)) => {
                    tracing::info!(characters = text.chars().count(), view_only, "boundary clipboard text dropped: the computer does not take it from this helper right now");
                }
                Some(command @ (ClientCommand::Pointer { .. } | ClientCommand::Key { .. })) if allowed && !view_only => {
                    for event in input.translate(command, size) { session.input(event)?; }
                }
                Some(ClientCommand::Agent(intent)) => {
                    let is_exec = matches!(intent.kind, remote_core::intent::IntentKind::Exec { .. });
                    match session.tools() {
                        Some(client) if is_exec && client.allowed() => exec(client, intent, events.clone()),
                        client => {
                            let why = match (is_exec, client) {
                                (true, Some(_)) => NOT_ALLOWED,
                                (true, None) => TOO_OLD,
                                _ => "Boundary serves exec natively and nothing else; the other intents are lowered to input by the plane",
                            };
                            emit(events, SessionEvent::AgentRefused(intent.refuse(why))).await?;
                        }
                    }
                }
                _ => {},
            }
        }
    }
}
#[derive(Default)]
struct InputState {
    buttons: u16,
    modifiers: u8,
    /// Letters and digits sent down as keys, for shortcuts, so each gets
    /// its release however the modifiers changed meanwhile.
    letters: Vec<char>,
}
impl InputState {
    fn translate(&mut self, command: ClientCommand, size: (u16, u16)) -> Vec<Input> {
        let mut out = Vec::new();
        match command {
            ClientCommand::Pointer { x, y, button_mask } if size.0 > 0 && size.1 > 0 => {
                out.push(Input::Move {
                    x: x.min(size.0 - 1) as f32 / size.0.saturating_sub(1).max(1) as f32,
                    y: y.min(size.1 - 1) as f32 / size.1.saturating_sub(1).max(1) as f32,
                });
                for (mask, button) in [(1, Button::Left), (2, Button::Middle), (4, Button::Right)] {
                    if (self.buttons ^ button_mask) & mask != 0 {
                        out.push(Input::Button {
                            button,
                            down: button_mask & mask != 0,
                        });
                    }
                }
                // One press of RFB wheel button 4 or 5 is one click of the
                // wheel, and one click is one notch on the computer, which
                // scrolls as far as that computer's own wheel would. Three
                // here scrolled nine lines a click on Windows.
                if button_mask & 8 != 0 && self.buttons & 8 == 0 {
                    out.push(Input::Scroll { lines: -1 });
                }
                if button_mask & 16 != 0 && self.buttons & 16 == 0 {
                    out.push(Input::Scroll { lines: 1 });
                }
                self.buttons = button_mask;
            }
            ClientCommand::Key { keysym, down, .. } => {
                let special = match keysym {
                    0xff0d => Some(Key::Enter),
                    0xff09 => Some(Key::Tab),
                    0xff1b => Some(Key::Escape),
                    0xff08 => Some(Key::Backspace),
                    0xffff => Some(Key::Delete),
                    0xff51 => Some(Key::Left),
                    0xff53 => Some(Key::Right),
                    0xff52 => Some(Key::Up),
                    0xff54 => Some(Key::Down),
                    0xff50 => Some(Key::Home),
                    0xff57 => Some(Key::End),
                    0xff55 => Some(Key::PageUp),
                    0xff56 => Some(Key::PageDown),
                    0xffe1 | 0xffe2 => Some(Key::Shift),
                    0xffe3 | 0xffe4 => Some(Key::Control),
                    0xffe9 | 0xffea => Some(Key::Alt),
                    0xffeb | 0xffec | 0xffe7 | 0xffe8 => Some(Key::Meta),
                    _ => None,
                };
                if let Some(key) = special {
                    let mask = match key {
                        Key::Control => 1,
                        Key::Alt => 2,
                        Key::Meta => 4,
                        _ => 0,
                    };
                    if down {
                        self.modifiers |= mask;
                    } else {
                        self.modifiers &= !mask;
                    }
                    out.push(Input::Key { key, down });
                } else {
                    let code = if keysym & 0xff000000 == 0x01000000 {
                        keysym & 0x00ffffff
                    } else {
                        keysym
                    };
                    if let Some(c) = char::from_u32(code).filter(|c| !c.is_control()) {
                        let letter = c.to_ascii_lowercase();
                        if c.is_ascii_alphanumeric() && down && self.modifiers != 0 {
                            self.letters.push(letter);
                            out.push(Input::Key {
                                key: Key::Letter(letter),
                                down,
                            });
                        } else if !down {
                            // Only a key sent down is let go. A typed
                            // character went as text, whole, when it was
                            // pressed, and releasing a key the computer
                            // never saw pressed reached Windows as a stray
                            // key up between two typed characters.
                            if let Some(at) = self.letters.iter().position(|l| *l == letter) {
                                self.letters.remove(at);
                                out.push(Input::Key {
                                    key: Key::Letter(letter),
                                    down,
                                });
                            }
                        } else {
                            out.push(Input::Text(c.to_string()));
                        }
                    }
                }
            }
            _ => {}
        }
        out
    }
}
/// The H.264 the computer sends while much of its screen moves, on its way
/// to the window's WebCodecs decoder.
#[derive(Default)]
struct Video {
    /// The window's decoder has started on this stream since the last
    /// resize, so a picture may follow on from the one before.
    started: bool,
    /// Video has drawn since the last whole screen of tiles, so `current`
    /// is not what the window shows.
    stale: bool,
    /// Where the last picture went, and its own size. A picture for another
    /// part of the screen, or of another size, comes from another encoder.
    last: Option<(Rect, u16, u16)>,
}
impl Video {
    /// The decoder context every Boundary picture goes to: one, for the
    /// whole screen or the part of it the pictures cover.
    const CONTEXT: u32 = 0;

    /// The window's rectangle for `unit` on a screen of `size`: the whole
    /// screen, or the part the picture covers, which the window stretches
    /// the picture to fill.
    fn rect(
        &mut self,
        unit: boundary_session::VideoUnit,
        size: (u16, u16),
        resized: bool,
    ) -> DecodedRect {
        let rect = match unit.area {
            Some(area) => Rect {
                x: area.x as u16,
                y: area.y as u16,
                width: area.width as u16,
                height: area.height as u16,
            },
            None => Rect {
                x: 0,
                y: 0,
                width: size.0,
                height: size.1,
            },
        };
        let shape = (rect, unit.width as u16, unit.height as u16);
        // A new encoder, a new size, or pictures for another part of the
        // screen start the decoder again, which it can only do on a
        // keyframe: the host sends one at each.
        let moved = self.last.is_some_and(|last| last != shape);
        let reset = unit.fresh || resized || moved || !self.started;
        self.started = true;
        self.stale = true;
        self.last = Some(shape);
        DecodedRect {
            rect,
            payload: RectPayload::H264 {
                data: unit.data,
                flags: 0,
                context_id: Self::CONTEXT,
                reset,
                keyframe: unit.keyframe,
            },
        }
    }
}

/// Whether `rects` together cover every pixel of `whole`, overlaps and all.
/// The area of their union is measured on the grid their own edges make, so
/// a few hundred tiles cost a few hundred thousand cell checks at most.
fn covers(rects: impl Iterator<Item = Rect>, whole: Rect) -> bool {
    let clipped: Vec<(u32, u32, u32, u32)> = rects
        .filter_map(|r| {
            let x0 = u32::from(r.x).max(u32::from(whole.x));
            let y0 = u32::from(r.y).max(u32::from(whole.y));
            let x1 = (u32::from(r.x) + u32::from(r.width))
                .min(u32::from(whole.x) + u32::from(whole.width));
            let y1 = (u32::from(r.y) + u32::from(r.height))
                .min(u32::from(whole.y) + u32::from(whole.height));
            (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
        })
        .collect();
    let mut xs: Vec<u32> = clipped.iter().flat_map(|r| [r.0, r.2]).collect();
    let mut ys: Vec<u32> = clipped.iter().flat_map(|r| [r.1, r.3]).collect();
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    let mut area = 0u64;
    for col in xs.windows(2) {
        for row in ys.windows(2) {
            if clipped
                .iter()
                .any(|r| r.0 <= col[0] && col[1] <= r.2 && r.1 <= row[0] && row[1] <= r.3)
            {
                area += u64::from(col[1] - col[0]) * u64::from(row[1] - row[0]);
            }
        }
    }
    area == u64::from(whole.width) * u64::from(whole.height)
}

/// One changed rectangle of a Boundary screen, as its own pixels.
fn crop(frame: &boundary_session::Frame, r: &boundary_session::Rect) -> DecodedRect {
    let stride = frame.width as usize * 4;
    let mut rgba = Vec::with_capacity(r.width as usize * r.height as usize * 4);
    for y in r.y..r.y + r.height {
        let i = y as usize * stride + r.x as usize * 4;
        rgba.extend_from_slice(&frame.rgba[i..i + r.width as usize * 4]);
    }
    DecodedRect {
        rect: Rect {
            x: r.x as u16,
            y: r.y as u16,
            width: r.width as u16,
            height: r.height as u16,
        },
        payload: RectPayload::Rgba(rgba),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u16, y: u16, width: u16, height: u16) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// The tiles video got wrong, in two corners: their box is the whole
    /// screen, and they cover almost none of it. Video still owns the rest.
    #[test]
    fn tiles_in_opposite_corners_do_not_cover_the_screen() {
        let whole = rect(0, 0, 1920, 1080);
        let corners = [rect(0, 0, 64, 64), rect(1856, 1016, 64, 64)];
        assert_eq!(corners[0].union(&corners[1]), whole);
        assert!(!covers(corners.into_iter(), whole));
    }

    #[test]
    fn the_whole_screen_or_tiles_that_fill_it_cover_it() {
        let whole = rect(0, 0, 1920, 1080);
        assert!(covers([whole].into_iter(), whole));
        // Rows of tiles, overlapping where they meet, with nothing left out.
        let rows = [
            rect(0, 0, 1920, 600),
            rect(0, 540, 1000, 540),
            rect(990, 540, 930, 540),
        ];
        assert!(covers(rows.into_iter(), whole));
        // One tile short.
        let short = [rect(0, 0, 1920, 1016), rect(0, 1016, 1856, 64)];
        assert!(!covers(short.into_iter(), whole));
        assert!(!covers(std::iter::empty(), whole));
    }

    #[test]
    fn a_saved_port_is_added_only_where_one_is_missing() {
        let id = "0300000000000000000000000000000000000000000000000000000000000000";
        assert_eq!(with_port(id, 5940), id);
        assert_eq!(with_port("10.42.0.2", 0), "10.42.0.2");
        assert_eq!(with_port("10.42.0.2", 6000), "10.42.0.2:6000");
        assert_eq!(with_port("10.42.0.2:7000", 6000), "10.42.0.2:7000");
        assert_eq!(with_port("fd00::2", 6000), "[fd00::2]:6000");
        assert_eq!(with_port("[fd00::2]:7000", 6000), "[fd00::2]:7000");
        assert_eq!(
            with_port(&format!("{id}@box"), 6000),
            format!("{id}@box:6000")
        );
    }
    #[test]
    fn never_use_relays_turns_relays_off_for_every_session() {
        let driver = BoundaryDriver::default();
        assert!(!driver.never_relay(), "off by default");
        assert!(network_options(driver.never_relay()).relay);
        driver.set_never_relay(true);
        let options = network_options(driver.never_relay());
        assert!(!options.relay && options.relay_url.is_none() && options.bind_ip.is_none());
    }
    #[test]
    fn video_in_part_of_the_screen_is_asked_for_only_when_turned_on() {
        let driver = BoundaryDriver::default();
        assert!(!driver.video_area(), "off by default");
        assert!(!abilities(driver.video_area()).video_area);
        driver.set_video_area(true);
        let on = abilities(driver.video_area());
        // Never without video itself, which Linux does not take.
        assert_eq!(on.video_area, on.video);
        assert_eq!(on.video, !cfg!(target_os = "linux"));
    }
    fn unit(
        width: u32,
        height: u32,
        area: Option<boundary_session::Rect>,
        fresh: bool,
    ) -> boundary_session::VideoUnit {
        boundary_session::VideoUnit {
            width,
            height,
            data: vec![0, 0, 0, 1, 0x65],
            keyframe: fresh,
            fresh,
            captured: None,
            area,
        }
    }
    fn reset(rect: &DecodedRect) -> bool {
        match rect.payload {
            RectPayload::H264 { reset, .. } => reset,
            _ => panic!("not video"),
        }
    }
    #[test]
    fn video_for_part_of_the_screen_goes_to_that_part_and_starts_the_decoder_on_a_new_one() {
        let mut video = Video::default();
        let area = |x, width| boundary_session::Rect {
            x,
            y: 64,
            width,
            height: 128,
        };
        let size = (1920, 1200);
        // Whole screen first.
        let first = video.rect(unit(1920, 1200, None, true), size, true);
        assert_eq!(first.rect, rect(0, 0, 1920, 1200));
        assert!(reset(&first));
        assert!(!reset(&video.rect(
            unit(1920, 1200, None, false),
            size,
            false
        )));
        // Then a part, at its own place, half the size: a new decoder.
        let part = video.rect(unit(128, 64, Some(area(128, 256)), false), size, false);
        assert_eq!(part.rect, rect(128, 64, 256, 128));
        assert!(
            reset(&part),
            "another part of the screen starts the decoder again"
        );
        assert!(!reset(&video.rect(
            unit(128, 64, Some(area(128, 256)), false),
            size,
            false
        )));
        // The same part at full size, then another part.
        assert!(reset(&video.rect(
            unit(256, 128, Some(area(128, 256)), false),
            size,
            false
        )));
        assert!(reset(&video.rect(
            unit(256, 128, Some(area(0, 256)), false),
            size,
            false
        )));
        // And back to the whole screen.
        assert!(reset(&video.rect(
            unit(1920, 1200, None, false),
            size,
            false
        )));
        assert!(video.stale);
    }
    #[test]
    fn coordinates_buttons_and_unicode_are_translated() {
        let mut state = InputState::default();
        let events = state.translate(
            ClientCommand::Pointer {
                x: 639,
                y: 359,
                button_mask: 1,
            },
            (640, 360),
        );
        assert!(matches!(events[0], Input::Move { x: 1.0, y: 1.0 }));
        assert!(matches!(
            events[1],
            Input::Button {
                button: Button::Left,
                down: true
            }
        ));
        let events = state.translate(
            ClientCommand::Key {
                keysym: 0x010003bb,
                keycode: None,
                down: true,
            },
            (640, 360),
        );
        assert!(matches!(&events[0], Input::Text(s) if s == "λ"));
    }
    fn key(state: &mut InputState, keysym: u32, down: bool) -> Vec<Input> {
        state.translate(
            ClientCommand::Key {
                keysym,
                keycode: None,
                down,
            },
            (640, 360),
        )
    }

    /// `dvv type` and a person typing both press and release each key. A
    /// letter or digit went down as text and came up as a key release the
    /// computer never saw pressed, which reached Windows as a stray key up
    /// between two typed characters.
    #[test]
    fn a_typed_character_is_one_text_event_and_nothing_on_release() {
        let mut state = InputState::default();
        for c in "aZ0@é".chars() {
            let keysym = if c.is_ascii() {
                c as u32
            } else {
                0x0100_0000 | c as u32
            };
            let pressed = key(&mut state, keysym, true);
            assert!(
                matches!(pressed.as_slice(), [Input::Text(s)] if *s == c.to_string()),
                "{c} pressed: {pressed:?}"
            );
            let released = key(&mut state, keysym, false);
            assert!(released.is_empty(), "{c} released: {released:?}");
        }
    }

    /// A shortcut goes as keys, and its letter is let go even when Control
    /// comes up first.
    #[test]
    fn a_shortcut_letter_is_released_after_its_modifier() {
        let mut state = InputState::default();
        key(&mut state, 0xffe3, true);
        let pressed = key(&mut state, 's' as u32, true);
        assert!(matches!(
            pressed.as_slice(),
            [Input::Key {
                key: Key::Letter('s'),
                down: true
            }]
        ));
        key(&mut state, 0xffe3, false);
        let released = key(&mut state, 's' as u32, false);
        assert!(matches!(
            released.as_slice(),
            [Input::Key {
                key: Key::Letter('s'),
                down: false
            }]
        ));
        assert!(key(&mut state, 's' as u32, false).is_empty());
    }

    /// A viewer sends a wheel click as RFB button 4 or 5 pressed and let
    /// go. Each click is one notch on the computer: three made one click
    /// scroll nine lines on Windows, which turns a notch into three lines.
    #[test]
    fn one_wheel_click_is_one_notch() {
        let mut state = InputState::default();
        let mut scrolled = Vec::new();
        for button_mask in [8, 0, 16, 0, 16, 0] {
            for event in state.translate(
                ClientCommand::Pointer {
                    x: 10,
                    y: 10,
                    button_mask,
                },
                (640, 360),
            ) {
                if let Input::Scroll { lines } = event {
                    scrolled.push(lines);
                }
            }
        }
        assert_eq!(scrolled, [-1, 1, 1]);
    }

    #[test]
    fn bad_invitation_is_never_registered() {
        let driver = BoundaryDriver::default();
        assert!(driver.prepare("bad".into(), "Helper".into()).is_err());
        assert!(driver.pending.lock().is_empty());
    }
}
