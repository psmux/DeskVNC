//! Unattended access before anyone signs in.
//!
//! The app the person sees starts when they sign in, so after a restart the
//! computer could not be reached until somebody signed in at it, which is
//! the one moment a helper cannot ask for. This adds a copy with no window
//! that runs at the sign in screen, as the same machine ID and with the same
//! paired helpers and password, read from the person's own data folder.
//!
//! On macOS launchd starts it in the login window session, as root, from a
//! copy of the whole app under /Library/Application Support that only an
//! administrator can change, with root's own home folder as HOME and the
//! person's home given apart. On
//! Windows a service starts it in the console session, as SYSTEM, whenever
//! nobody is signed in there, and while the session is locked, because the
//! lock screen is out of a person's programs' sight too. On Linux a systemd
//! service starts it while the screen shows the display manager's sign in
//! screen, as the person who set it up (see `service.rs`). Either way it
//! steps aside once somebody signs in or unlocks, and the app in the tray
//! takes over the ID.
//!
//! Nobody is at the sign in screen to approve a helper, so a helper who is
//! not paired and has no password is turned away, and no helper's tools may
//! run anything: they would run as the system.
//!
//! Run as root on macOS or as SYSTEM on Windows, it reads and writes the
//! person's folder only through [`boundary_session::owned`]: the log, the
//! lock, who may connect and the machine key. It never follows a link or
//! junction the person put there and makes no folder and no key. On macOS
//! it hands back to the person any file root made.

use crate::handover;
use anyhow::{Context, Result};
use boundary_session::unattended::{self, Access, Notice};
use std::time::Duration;

/// How often the host looks at whether it should still be running.
const TICK: Duration = Duration::from_secs(2);

/// The host at the sign in screen. Returns when somebody has signed in.
pub fn host() -> Result<()> {
    #[cfg(windows)]
    boundary_platform::system::follow_input_desktop();
    let runtime = tokio::runtime::Runtime::new().context("Cannot start the connection runtime")?;
    runtime.block_on(serve())
}

/// A line in `sign-in-screen.log` beside the machine ID, which is the one
/// place to look when a helper reaches the computer at the sign in screen
/// and sees nothing: nobody is signed in to show an error to.
fn note(dir: &std::path::Path, line: &str) {
    crate::journal::note(dir, "sign-in-screen.log", line);
}

/// Capture one frame and say what came back, so a black screen can be told
/// apart from a screen that has nothing on it.
fn probe(display: u32) -> String {
    let frame = boundary_platform::open(display).and_then(|mut desktop| desktop.capture());
    #[cfg(windows)]
    let desktop = boundary_platform::system::attached_desktop().unwrap_or_else(|| "?".into());
    #[cfg(not(windows))]
    let desktop = "-";
    match frame {
        Ok(frame) => format!(
            "first frame {}x{} on desktop {desktop}, {}",
            frame.width,
            frame.height,
            if frame.rgba.chunks(4).all(|p| p[..3] == [0, 0, 0]) {
                "all black"
            } else {
                "has a picture"
            }
        ),
        Err(error) => format!("capture failed on desktop {desktop}: {error:#}"),
    }
}

async fn serve() -> Result<()> {
    let dir = boundary_provision::platform::data_dir()?;
    let access_path = dir.join("access.json");
    // launchd starts this again whenever it ends. Should it ever do so
    // behind a signed in session, end at once, before writing to the log.
    if signed_in() {
        return Ok(());
    }
    // Linux only: the service says which display, or why there is none.
    let unavailable = unavailable();
    match std::env::var("DISPLAY") {
        Ok(display) if cfg!(target_os = "linux") => {
            note(&dir, &format!("started on X display {display}"))
        }
        _ => note(
            &dir,
            &format!(
                "started, version {} from {}",
                env!("CARGO_PKG_VERSION"),
                std::env::current_exe()
                    .map(|e| e.display().to_string())
                    .unwrap_or_default()
            ),
        ),
    }
    // Whoever listens holds this. The app in the tray lets go of it when the
    // screen locks; with fast user switching it may still hold it behind the
    // sign in screen. Two copies listening as one ID push each other off the
    // relay, so this waits its turn.
    // At the person's desktop it waits only a little: the service starts
    // it there when nobody has held the ID for a while (handover.rs), so it
    // gets it at once unless the app in the tray took it first.
    let mut at_desktop_since: Option<tokio::time::Instant> = None;
    let _lock = loop {
        if signed_in() {
            return Ok(());
        }
        // While the service answers for this computer, this copy is the
        // one to answer at the person's desktop too, so it waits its turn.
        let keep = cfg!(windows) && Access::load(&access_path).map_or(true, |a| a.keep_answering);
        if !at_desktop() || keep {
            at_desktop_since = None;
        } else if at_desktop_since
            .get_or_insert_with(tokio::time::Instant::now)
            .elapsed()
            >= STANDBY
        {
            return Ok(());
        }
        if let Ok(Some(lock)) = boundary_provision::platform::claim_unattended() {
            break lock;
        }
        // Looked at often, so the ID is answered again soon after somebody
        // signs out and the app in the tray lets go of it.
        tokio::time::sleep(CLAIM_TICK).await;
    };
    event(&dir, &handover::Event::Started(std::process::id()));
    let mut listener = None;
    // Helpers being served, by key.
    let mut sessions: Vec<(String, String, boundary_session::Session)> = Vec::new();
    let mut told_no_key = false;
    // After a listener stops, the next waits, longer each time it stops
    // again before it was listening, so a network that stays down is not
    // tried again every tick. Quick in the first minutes, as at boot.
    let started = tokio::time::Instant::now();
    let mut wait = Duration::ZERO;
    let mut listen_after = tokio::time::Instant::now();
    // Whether the person was at their own desktop, signed in and unlocked,
    // last time round, and the last request to end a session that was
    // acted on.
    let mut was_at_desktop = false;
    let mut ended_request = 0u64;
    // Helpers who are not paired, waiting while the person signed in is
    // asked about them in the app in the tray: the question's id, and where
    // their answer goes.
    let mut asking: Vec<(u64, tokio::sync::oneshot::Sender<unattended::Asked>)> = Vec::new();
    let mut last_id = 0u64;
    loop {
        if signed_in() {
            return Ok(());
        }
        let here = at_desktop();
        let access = Access::load(&access_path).unwrap_or_default();
        let keep = access.keep_answering;
        if here && !was_at_desktop {
            note(
                &dir,
                &format!(
                    "the person is at their desktop, at {} ms; {}",
                    handover::now_ms(),
                    if keep {
                        "answering from the service, as set"
                    } else {
                        "answering until the app takes over"
                    }
                ),
            );
        }
        was_at_desktop = here;
        let step = handover::decide(handover::Seen {
            at_desktop: here,
            claimed: true,
            sessions: sessions.len(),
            asked: read_note(&dir, handover::WANTED)
                .is_some_and(|n| handover::fresh(&n, handover::now_ms(), handover::FRESH)),
            keep,
            tools_waiting: here && {
                sessions.iter().any(|(peer, _, session)| {
                    !session.tools_allowed()
                        && access
                            .helpers
                            .iter()
                            .any(|h| h.id == *peer && h.tools && access.computer.tools)
                })
            },
        });
        if step != handover::Step::Serve {
            event(&dir, &handover::Event::SteppedAside);
            note(
                &dir,
                &format!(
                    "stepped aside for the app in the tray, at {} ms",
                    handover::now_ms()
                ),
            );
            return Ok(());
        }
        // The person, signed in, ended a session this copy serves.
        if let Some((at, peer)) =
            read_note(&dir, handover::END).and_then(|n| handover::end_request(&n))
            && at > ended_request
        {
            ended_request = at;
            for (_, name, session) in sessions.iter().filter(|(p, _, _)| *p == peer) {
                note(
                    &dir,
                    &format!("ended {name}'s session, as the person asked"),
                );
                session.stop();
            }
        }
        let enabled = access.enabled;
        if !enabled {
            listener = None;
            sessions.clear();
        } else if listener.is_none() && tokio::time::Instant::now() >= listen_after {
            // Made by the app when unattended access was switched on. This
            // copy runs as root on macOS and makes nothing in the person's
            // folder, so without one it waits for the app to make it.
            let key = match unattended::load_key(&dir.join("machine.key")) {
                Ok(key) => key,
                Err(error) => {
                    if !told_no_key {
                        note(&dir, &format!("no machine ID to listen as: {error:#}"));
                        told_no_key = true;
                    }
                    tokio::time::sleep(TICK).await;
                    continue;
                }
            };
            if let Some(reason) = unavailable.clone() {
                // Listen anyway, so a helper who connects is told why there
                // is no picture instead of waiting on a computer that never
                // answers.
                note(&dir, &format!("cannot show the sign in screen: {reason}"));
                listener = Some(unattended::listen_at_login(
                    boundary_session::HostOptions::default(),
                    key,
                    access_path.clone(),
                    move || Err(anyhow::anyhow!("{reason}")),
                ));
                continue;
            }
            if let Some(socket) = brokered() {
                // A Wayland sign in screen, read and driven by the service.
                note(
                    &dir,
                    "sharing the Wayland sign in screen through the service",
                );
                listener = Some(unattended::listen_at_login(
                    boundary_session::HostOptions::default(),
                    key,
                    access_path.clone(),
                    move || open_brokered(&socket),
                ));
                continue;
            }
            let display = boundary_platform::displays()
                .ok()
                .and_then(|all| all.first().map(|d| d.id));
            if let Some(display) = display {
                let probed = tokio::task::spawn_blocking(move || probe(display))
                    .await
                    .unwrap_or_default();
                note(&dir, &probed);
                // The display is found again when a helper arrives. Its ID
                // can change while this listens: on a Mac with no monitor the
                // screen is a virtual one that is made again after somebody
                // signs out, and holding on to the first ID ended every
                // session with "The selected display is no longer
                // connected".
                listener = Some(match system_tools_file() {
                    _ if cfg!(windows) => unattended::listen_from_service(
                        boundary_session::HostOptions::default(),
                        key,
                        access_path.clone(),
                        system_tools_file(),
                        service_hooks(),
                        boundary_platform::open_primary,
                    ),
                    Some(file) => unattended::listen_at_login_with_system_tools(
                        boundary_session::HostOptions::default(),
                        key,
                        access_path.clone(),
                        file,
                        boundary_platform::open_primary,
                    ),
                    None => unattended::listen_at_login(
                        boundary_session::HostOptions::default(),
                        key,
                        access_path.clone(),
                        boundary_platform::open_primary,
                    ),
                });
            } else {
                note(&dir, "no display to share");
            }
        }
        let mut finished = false;
        if let Some(l) = listener.as_mut() {
            while let Ok(notice) = l.notices.try_recv() {
                match notice {
                    // Held until it ends; dropping it would end it.
                    Notice::Ready { machine, .. } => {
                        note(
                            &dir,
                            &format!("listening as {machine}, at {} ms", handover::now_ms()),
                        );
                        wait = Duration::ZERO;
                    }
                    Notice::Connected {
                        session,
                        name,
                        peer,
                        permissions,
                        ..
                    } => {
                        note(
                            &dir,
                            &format!(
                                "{name} connected{}",
                                if permissions.system_tools {
                                    ", and may run commands as the system account"
                                } else {
                                    ""
                                }
                            ),
                        );
                        event(
                            &dir,
                            &handover::Event::Connected {
                                peer: peer.clone(),
                                name: name.clone(),
                            },
                        );
                        sessions.push((peer, name, session));
                    }
                    Notice::Paired {
                        name,
                        peer,
                        permissions,
                    } => {
                        // Saved by the app once the person signs in: this
                        // copy never writes their settings.
                        note(&dir, &format!("{name} used the password; to be paired"));
                        event(
                            &dir,
                            &handover::Event::Paired {
                                peer,
                                name,
                                permissions: serde_json::to_string(&permissions)
                                    .unwrap_or_default(),
                            },
                        );
                    }
                    Notice::Ask {
                        name,
                        peer,
                        tools,
                        clipboard,
                        answer,
                    } if here => {
                        // This copy has no window to ask in, so the app in
                        // the tray asks for it. It is the person's own
                        // window, and the service starts it at sign in.
                        let id = handover::now_ms().max(last_id + 1);
                        last_id = id;
                        note(&dir, &format!("asking the person about {name}"));
                        event(
                            &dir,
                            &handover::Event::Asking {
                                id,
                                peer,
                                tools,
                                clipboard,
                                name,
                            },
                        );
                        asking.push((id, answer));
                    }
                    Notice::Ask { name, .. } => {
                        // Nobody at their desktop to ask: dropping the answer
                        // turns the helper away, telling them to use the
                        // password or be paired.
                        note(&dir, &format!("nobody at the desktop to ask about {name}"));
                    }
                    Notice::Refused { name, reason, .. } => {
                        note(&dir, &format!("turned away {name}: {reason}"));
                    }
                    Notice::Status(status) => note(&dir, &status),
                    Notice::Finished(result) => {
                        note(&dir, &format!("stopped listening: {result:?}"));
                        finished = true;
                    }
                    _ => {}
                }
            }
        }
        if !asking.is_empty() {
            if let Some(said) = read_note(&dir, handover::ANSWER)
                .and_then(|n| handover::Answer::parse(&n))
                && let Some(at) = asking.iter().position(|(id, _)| *id == said.id)
            {
                let (id, answer) = asking.remove(at);
                let _ = answer.send(asked(said));
                event(&dir, &handover::Event::Settled { id });
            }
            // The helper left, or a minute went by with no answer.
            asking.retain(|(id, answer)| {
                let open = !answer.is_closed();
                if !open {
                    event(&dir, &handover::Event::Settled { id: *id });
                }
                open
            });
        }
        sessions.retain_mut(|(peer, name, session)| {
            while let Ok(event_) = session.events.try_recv() {
                match event_ {
                    // What a helper's tools did here, which as this copy
                    // runs as the system account, is kept apart and shown to
                    // the person on the sharing screen.
                    boundary_session::Event::Activity(line) => {
                        crate::journal::note(&dir, SYSTEM_COMMANDS_LOG, &format!("{name}: {line}"));
                    }
                    boundary_session::Event::Finished(_) => {
                        event(&dir, &handover::Event::Ended { peer: peer.clone() });
                        return false;
                    }
                    _ => {}
                }
            }
            true
        });
        if finished {
            // Lost the network, most likely. Start again after a while.
            listener = None;
            for (peer, _, _) in sessions.drain(..) {
                event(&dir, &handover::Event::Ended { peer });
            }
            wait = unattended::relisten_wait_since(wait, started.elapsed());
            listen_after = tokio::time::Instant::now() + wait;
            note(
                &dir,
                &format!("listening again in {} seconds", wait.as_secs()),
            );
        }
        tokio::time::sleep(LOOP_TICK).await;
    }
}

/// How often the copy waiting for the ID looks again.
const CLAIM_TICK: Duration = Duration::from_millis(250);
/// How long the copy waits for the ID while the person is at their
/// desktop before it leaves it to whoever holds it.
const STANDBY: Duration = Duration::from_secs(10);
/// How often the copy that answers looks at the screen, its helpers and
/// whether to hand over.
const LOOP_TICK: Duration = Duration::from_millis(500);

/// The log of what helpers' tools did through the copy that runs as the
/// system account, beside the machine ID, shown on the sharing screen.
pub use boundary_provision::handover::SYSTEM_COMMANDS_LOG;

/// The person's answer as the listener takes it. Never a pairing: the app
/// in the tray saves that, as this copy does not write the person's
/// settings.
fn asked(said: handover::Answer) -> unattended::Asked {
    unattended::Asked {
        approval: match said.control {
            None => boundary_session::Approval::Deny,
            Some(true) => boundary_session::Approval::Control,
            Some(false) => boundary_session::Approval::View,
        },
        tools: said.tools,
        clipboard: said.clipboard,
        pair: false,
    }
}

/// Add an event to the log the app in the tray reads.
fn event(dir: &std::path::Path, event: &handover::Event) {
    crate::journal::note(dir, handover::EVENTS, &event.line());
}

/// A short note the app in the tray left, read without following a link.
fn read_note(dir: &std::path::Path, name: &str) -> Option<String> {
    let bytes = boundary_session::owned::read(&dir.join(name), 256).ok()?;
    String::from_utf8(bytes).ok()
}

/// Whether the person is signed in to this session and at their own,
/// unlocked desktop, where the app in the tray should answer.
#[cfg(windows)]
fn at_desktop() -> bool {
    use boundary_platform::system;
    system::console()
        .is_some_and(|c| c.signed_in && !c.locked && Some(c.session) == system::own_session())
}
#[cfg(not(windows))]
fn at_desktop() -> bool {
    false
}

/// The administrator's file saying who may run commands as the system
/// account, beside the copy the service runs, which only an administrator
/// can change. Windows only, and only for that copy.
#[cfg(windows)]
fn system_tools_file() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let installed = imp::installed().ok()?;
    (exe == installed).then(|| exe.with_file_name(boundary_session::permissions::SystemTools::FILE))
}
#[cfg(not(windows))]
fn system_tools_file() -> Option<std::path::PathBuf> {
    None
}

/// What the copy the service starts needs to go on answering after sign in
/// with every feature the app has: whether somebody is signed in to the
/// session it shows, and that person as an account for helpers' commands.
#[cfg(windows)]
fn service_hooks() -> unattended::ServiceHooks {
    use boundary_platform::system;
    unattended::ServiceHooks {
        signed_in: std::sync::Arc::new(|| {
            system::console()
                .is_some_and(|c| c.signed_in && Some(c.session) == system::own_session())
        }),
        person: std::sync::Arc::new(|elevated| {
            let session = system::own_session().context("This copy cannot find its session")?;
            let account = system::person_account(session, elevated)?;
            Ok(std::sync::Arc::new(account)
                as std::sync::Arc<dyn boundary_session::tools::Account>)
        }),
    }
}
#[cfg(not(windows))]
fn service_hooks() -> unattended::ServiceHooks {
    unattended::ServiceHooks {
        signed_in: std::sync::Arc::new(|| false),
        person: std::sync::Arc::new(|_| anyhow::bail!("Only on Windows")),
    }
}

/// Why the Linux service could not give this host a screen, which every
/// helper who connects is told.
#[cfg(target_os = "linux")]
fn unavailable() -> Option<String> {
    std::env::var(crate::service::UNAVAILABLE)
        .ok()
        .filter(|r| !r.is_empty())
}
#[cfg(not(target_os = "linux"))]
fn unavailable() -> Option<String> {
    None
}
/// The socket the Linux service serves a Wayland sign in screen on.
#[cfg(target_os = "linux")]
fn brokered() -> Option<String> {
    std::env::var(crate::service::BROKERED)
        .ok()
        .filter(|r| !r.is_empty())
}
#[cfg(not(target_os = "linux"))]
fn brokered() -> Option<String> {
    None
}
#[cfg(target_os = "linux")]
fn open_brokered(socket: &str) -> Result<Box<dyn boundary_session::Desktop>> {
    boundary_platform::open_brokered(socket)
}
#[cfg(not(target_os = "linux"))]
fn open_brokered(_: &str) -> Result<Box<dyn boundary_session::Desktop>> {
    anyhow::bail!("Only on Linux")
}

/// Whether somebody is signed in at the screen this host is on.
#[cfg(target_os = "macos")]
fn signed_in() -> bool {
    use std::os::unix::fs::MetadataExt;
    // root owns the console while the login window shows it.
    std::fs::metadata("/dev/console").is_ok_and(|m| m.uid() != 0)
}
/// The service stops this host when somebody signs in.
#[cfg(not(target_os = "macos"))]
fn signed_in() -> bool {
    false
}

/// The Windows service: start the host in the console session while nobody
/// is signed in there or it is locked, and stop it otherwise.
#[cfg(windows)]
pub fn service() -> Result<()> {
    boundary_platform::system::run_service(watch)
}

#[cfg(windows)]
fn watch(stop: &'static std::sync::atomic::AtomicBool) {
    use boundary_platform::system;
    use std::sync::atomic::Ordering;
    // The person's local app data folder, which holds the machine ID and who
    // may connect. Given when the service was installed.
    let owner = std::env::args()
        .skip_while(|a| a != "--service")
        .nth(1)
        .unwrap_or_default();
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // Windows takes Ctrl+Alt+Del from a service only: the SYSTEM copy asks
    // here for a helper who sends it.
    boundary_platform::secure::answer_ctrl_alt_del();
    let mut child: Option<(u32, system::Child)> = None;
    let mut secure: Option<(u32, system::Child)> = None;
    // The app in the tray the service started for this sign in, and when
    // to start it again (handover.rs).
    let mut tray = crate::handover::Tray::default();
    let mut tray_child: Option<system::Child> = None;
    // Whether anybody answers as this computer while somebody is at their
    // desktop, and the clock both are timed on.
    let mut watchdog = crate::handover::Watchdog::default();
    let clock = std::time::Instant::now();
    // The person's data folder, where `boundary_provision` keeps it.
    let dir = std::path::PathBuf::from(&owner).join("Boundary");
    // Update requests answered already, so each is acted on once.
    let mut handled: Vec<String> = Vec::new();
    // When this service started, taken now: a request made before it was
    // the service before it to answer.
    crate::update::started();
    while !stop.load(Ordering::Relaxed) {
        let console = system::console();
        let seen = console.as_ref().map(|c| (c.session, c.signed_in, c.locked));
        // Nobody signed in, or locked: either way the screen is the secure
        // desktop, which the app in the tray cannot see. The copy started
        // then is never stopped for a sign in or an unlock: it goes on
        // answering until the app in the tray has the ID (see handover.rs).
        // "Keep this computer reachable through the service": the copy
        // answers in the console session at all times.
        let keep_answering = boundary_session::unattended::Access::load(&dir.join("access.json"))
            .map_or(true, |a| a.keep_answering);
        let running = child.as_ref().filter(|(_, c)| c.running()).map(|(s, _)| *s);
        let start = match crate::handover::service(seen, running, keep_answering) {
            crate::handover::Service::Keep => None,
            crate::handover::Service::Start(session) => Some(session),
            crate::handover::Service::Replace(next) => match child.take() {
                // Never two answerers: the old copy is gone before another
                // starts, or it is tried again next time round.
                Some((session, old)) if !old.end(Duration::from_secs(10)) => {
                    crate::journal::note(
                        &dir,
                        "sign-in-screen.log",
                        "the copy for the last session has not ended yet; waiting for it",
                    );
                    child = Some((session, old));
                    None
                }
                _ => next,
            },
        };
        // Somebody is at their desktop and nobody has answered as this
        // computer for a while: the app in the tray was closed, crashed or
        // lost a fight with a second copy of itself. Answer from here again.
        let at_desktop = console.as_ref().is_some_and(|c| c.signed_in && !c.locked);
        let held = held(&dir);
        let copy_running = child.as_ref().is_some_and(|(_, c)| c.running());
        let start = match start {
            None if watchdog.tick(clock.elapsed(), at_desktop, held, copy_running) => {
                crate::journal::note(
                    &dir,
                    "sign-in-screen.log",
                    &format!(
                        "nobody has answered for this computer for {} seconds, at {} ms; answering from the service again",
                        crate::handover::UNANSWERED.as_secs(),
                        crate::handover::now_ms()
                    ),
                );
                seen.map(|(session, _, _)| session)
            }
            start => start,
        };
        if let Some(session) = start {
            child = system::spawn_in_session(
                session,
                &exe,
                "--login-screen",
                &[("LOCALAPPDATA", owner.as_str())],
            )
            .ok()
            .map(|c| (session, c));
        }
        // Somebody signed in: start the app in the tray for them now rather
        // than when Windows gets to its Run key, which can be two minutes.
        // Started again, waiting longer each time, if it ends while nobody
        // holds the ID.
        if seen.is_some_and(|(_, signed_in, _)| !signed_in) {
            tray_child = None;
        }
        let tray_running = tray_child.as_ref().is_some_and(|c| c.running());
        if let Some(session) = tray.tick(clock.elapsed(), seen, tray_running, held) {
            let again = tray_child.is_some();
            // Elevated when the person allowed helpers into windows that run
            // as administrator: a copy started from the Run key never is,
            // and lost that after every restart.
            let elevated = boundary_session::permissions::SystemTools::load(
                &exe.with_file_name(boundary_session::permissions::SystemTools::FILE),
            )
            .start_elevated;
            match system::spawn_as_user(session, &exe, "--background", elevated) {
                Ok(started) => {
                    tray_child = Some(started);
                    crate::journal::note(
                        &dir,
                        "sign-in-screen.log",
                        &format!(
                            "started the app for the person signed in{}, at {} ms",
                            if again { " again, as it had ended" } else { "" },
                            crate::handover::now_ms()
                        ),
                    )
                }
                Err(error) => crate::journal::note(
                    &dir,
                    "sign-in-screen.log",
                    &format!("could not start the app for the person signed in: {error:#}"),
                ),
            }
        }
        // Somebody signed in, locked or not: the copy that shows the app in
        // the tray a UAC prompt or the lock screen, so a session it serves
        // goes on through them. Kept running, since starting it at the
        // prompt would make the prompt wait for it.
        let wanted = console.filter(|c| c.signed_in).map(|c| c.session);
        keep(&mut secure, wanted, || {
            system::spawn_in_session(wanted?, &exe, "--secure-desktop", &[]).ok()
        });
        // DeskVNC carries a newer DeskVNC Support and asks this service to
        // take it (update.rs). Once it is in place, a process of its own
        // restarts the service, which stops this loop.
        if crate::update::serve(&dir, &mut handled)
            && let Err(error) = crate::update::spawn_restart()
        {
            crate::journal::note(
                &dir,
                "sign-in-screen.log",
                &format!("could not restart the service after updating it: {error:#}"),
            );
        }
        // A sign in, a sign out, a lock or an unlock wakes this at once.
        system::wait_for_change(Duration::from_secs(1));
    }
    for (_, old) in [child.take(), secure.take()].into_iter().flatten() {
        old.kill();
    }
}

/// Whether anybody holds the claim on this computer's ID in the person's
/// data folder `dir`. Taken as held when it cannot be looked at, so the
/// service never starts a second answerer on a guess.
#[cfg(windows)]
fn held(dir: &std::path::Path) -> bool {
    boundary_provision::platform::unattended_held(dir).unwrap_or(true)
}

/// Keep `child` running in the session `wanted`, or none when that is
/// `None`, starting it with `start`.
#[cfg(windows)]
fn keep(
    child: &mut Option<(u32, boundary_platform::system::Child)>,
    wanted: Option<u32>,
    start: impl FnOnce() -> Option<boundary_platform::system::Child>,
) {
    let current = child.as_ref().filter(|(_, c)| c.running()).map(|(s, _)| *s);
    if wanted == current {
        return;
    }
    if let Some((_, old)) = child.take() {
        old.kill();
    }
    if let Some(session) = wanted {
        *child = start().map(|c| (session, c));
    }
}

/// Whether the host is set up to run at the sign in screen.
pub fn enabled() -> bool {
    imp::enabled()
}

/// Set the host up, or take it away. Asks for an administrator.
pub fn set(on: bool) -> Result<()> {
    imp::set(on)
}

/// Why the copy at the sign in screen should be set up again.
#[derive(Clone, Debug, PartialEq, Eq)]
// Only macOS finds a copy to refresh.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Refresh {
    /// It runs from a place others than an administrator can change, as
    /// versions up to 0.36.7 set it up on macOS.
    Move,
    /// It is another version than this app.
    /// `running` is `None` when only the bytes differ and the version of
    /// the other copy is not known.
    Update { running: Option<String> },
}

impl Refresh {
    pub fn title(&self) -> String {
        match self {
            Refresh::Move => "The sign in screen copy should move".into(),
            Refresh::Update { running: Some(v) } if cfg!(windows) => {
                format!("The DeskVNC Support service is out of date: it runs version {v}")
            }
            Refresh::Update { running: None } if cfg!(windows) => {
                "The DeskVNC Support service is out of date: it runs an older copy".into()
            }

            Refresh::Update { running: Some(v) } => {
                format!("The sign in screen still runs version {v}")
            }
            Refresh::Update { running: None } => {
                "The sign in screen still runs an older copy".into()
            }
        }
    }
    pub fn detail(&self) -> String {
        match self {
            Refresh::Move => "It runs from DeskVNC Support in Applications, which your account can change. Moving it to a copy only an administrator can change asks for an administrator once.".into(),
            Refresh::Update { .. } => format!(
                "This app is version {}. Updating that copy asks for an administrator once.",
                env!("CARGO_PKG_VERSION")
            ),
        }
    }
    pub fn button(&self) -> &'static str {
        match self {
            Refresh::Move => "Move it",
            Refresh::Update { .. } => "Update it",
        }
    }
    /// A line for `unattended.log`.
    pub fn log_line(&self) -> String {
        match self {
            Refresh::Move => "the sign in screen copy runs from a place others than an administrator can change; offering to move it".into(),
            Refresh::Update { running } => format!(
                "the sign in screen copy is version {}, this app {}; offering to update it",
                running.as_deref().unwrap_or("unknown"),
                env!("CARGO_PKG_VERSION")
            ),
        }
    }
}

/// Whether the copy at the sign in screen should be set up again, which
/// switching it on does.
pub fn refresh() -> Option<Refresh> {
    #[cfg(target_os = "macos")]
    return imp::refresh();
    // The service runs the copy under Program Files, which only an
    // administrator can replace, so an update of this app leaves it behind
    // until the person agrees to one administrator prompt.
    #[cfg(windows)]
    {
        let (this, installed) = std::env::current_exe().ok().zip(imp::installed().ok())?;
        if !enabled() || this == installed || !installed.exists() {
            return None;
        }
        // Its version, read from the file: copies up to 0.37.0 carry none.
        let running = boundary_provision::instance::support_version(&installed);
        let key = boundary_provision::instance::version_key;
        if running
            .as_deref()
            .is_some_and(|v| key(v) > key(env!("CARGO_PKG_VERSION")))
        {
            // A newer service than this app: nothing to offer.
            return None;
        }
        (std::fs::read(&this).ok() != std::fs::read(&installed).ok())
            .then_some(Refresh::Update { running })
    }
    // The service runs its own copy under /usr/local, which only root can
    // replace: an older one is updated with one administrator password.
    #[cfg(target_os = "linux")]
    {
        let installed = std::path::Path::new(crate::service::PROGRAM);
        if !enabled() || !installed.is_file() {
            return None;
        }
        let this = std::env::current_exe().ok()?;
        if this.canonicalize().ok() == installed.canonicalize().ok() {
            return None;
        }
        let running = boundary_provision::instance::support_version(installed);
        let key = boundary_provision::instance::version_key;
        if running
            .as_deref()
            .is_some_and(|v| key(v) >= key(env!("CARGO_PKG_VERSION")))
        {
            return None;
        }
        Some(Refresh::Update { running })
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    return None;
}

#[cfg(target_os = "macos")]
pub use imp::run_elevated;

/// Whether this platform can run anything at the sign in screen.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", windows, target_os = "linux"));

#[cfg(target_os = "macos")]
mod imp {
    use super::Refresh;
    use anyhow::{Context, Result, bail, ensure};
    use std::path::{Path, PathBuf};

    const LABEL: &str = "com.psmux.deskvnc.support.login";
    /// The folder that holds the copy the sign in screen runs. launchd runs
    /// that copy as root, so it lives where only an administrator can change
    /// it, not in the app the person dragged to Applications, which belongs
    /// to them.
    pub(super) const ROOT_DIR: &str = "/Library/Application Support/DeskVNC Support";
    /// The whole signed app, copied with its signature, its notarization
    /// ticket and the section that lets it draw at the sign in screen, so
    /// macOS knows it as the same app for Accessibility and Screen Recording.
    pub(super) const ROOT_APP: &str =
        "/Library/Application Support/DeskVNC Support/DeskVNC Support.app";
    /// root's own home folder. The copy runs with it as HOME, so what
    /// macOS's frameworks keep for a program lands there and not in the
    /// person's home. The person's home is given in `PERSON_HOME` instead.
    const ROOT_HOME: &str = "/var/root";
    const BUNDLE_ID: &str = "com.psmux.deskvnc.support";
    /// The Apple team that signs DeskVNC Support releases. The release
    /// build gives it in `DESKVNC_TEAM_ID`, so a build from a checkout or a
    /// fork has none and does not set up the sign in screen copy.
    const TEAM: Option<&str> = option_env!("DESKVNC_TEAM_ID");

    fn plist() -> String {
        format!("/Library/LaunchAgents/{LABEL}.plist")
    }
    pub fn enabled() -> bool {
        Path::new(&plist()).exists()
    }

    /// One value from a property list file, as `plutil` prints it.
    fn plist_value(file: &str, key: &str) -> Option<String> {
        let output = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw", "-o", "-", file])
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    /// Whether `path` and every folder above it belong to root and nobody
    /// else may write them, with no link on the way.
    pub(super) fn root_only(path: &Path) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        ensure!(path.is_absolute(), "{} is not a full path", path.display());
        for step in path.ancestors() {
            let meta = std::fs::symlink_metadata(step)
                .with_context(|| format!("Cannot look at {}", step.display()))?;
            ensure!(
                !meta.file_type().is_symlink(),
                "{} is a link",
                step.display()
            );
            ensure!(
                meta.uid() == 0,
                "{} does not belong to root",
                step.display()
            );
            ensure!(
                meta.mode() & 0o022 == 0,
                "{} can be changed by others than root",
                step.display()
            );
        }
        Ok(())
    }

    /// Whether the copy at the sign in screen should be set up again: it
    /// runs from somewhere others than an administrator can change, which is
    /// how 0.36 set it up, or it is another version than this app.
    pub fn refresh() -> Option<Refresh> {
        if !enabled() {
            return None;
        }
        let program = plist_value(&plist(), "ProgramArguments.0")?;
        let program = Path::new(&program);
        if !program.starts_with(ROOT_APP) || root_only(program).is_err() {
            return Some(Refresh::Move);
        }
        let running = plist_value(
            &format!("{ROOT_APP}/Contents/Info.plist"),
            "CFBundleShortVersionString",
        )?;
        (running != env!("CARGO_PKG_VERSION")).then_some(Refresh::Update {
            running: Some(running),
        })
    }

    /// Run `script` as root, after macOS asks for an administrator.
    fn as_admin(script: &str) -> Result<()> {
        let output = std::process::Command::new("osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "do shell script (item 1 of argv) with administrator privileges",
                "-e",
                "end run",
                script,
            ])
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            if String::from_utf8_lossy(&output.stderr).contains("-128") {
                "Cancelled".to_string()
            } else {
                format!(
                    "macOS did not accept it: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                )
            }
        );
        Ok(())
    }

    /// The launchd job that starts the host at the sign in screen, running
    /// `exe` in the root copy for the person whose home is `home`.
    ///
    /// Started again whenever it ends, not only after a failure, for as
    /// long as the program exists. At boot launchd can start it before the
    /// window server lets anyone in, and it ended within two seconds with a
    /// clean exit, so a job that restarted only after a failure left the
    /// computer out of reach until somebody signed in and out. Keeping it
    /// alive on the program's path rather than always means a copy that was
    /// taken away leaves a job that does nothing, not one launchd tries to
    /// start every five seconds. macOS unloads a LoginWindow agent when
    /// somebody signs in, and the host steps aside before it takes the
    /// machine ID when somebody is signed in, so this cannot push the app in
    /// the tray off the relay.
    pub(super) fn launch_agent(exe: &str, home: &str) -> String {
        let escape = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let person = boundary_session::owned::PERSON_HOME;
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>AssociatedBundleIdentifiers</key><string>com.psmux.deskvnc.support</string>
<key>LimitLoadToSessionType</key><string>LoginWindow</string>
<key>ProgramArguments</key><array><string>{exe}</string><string>--login-screen</string></array>
<key>EnvironmentVariables</key><dict><key>HOME</key><string>{ROOT_HOME}</string><key>{person}</key><string>{home}</string></dict>
<key>WorkingDirectory</key><string>/</string>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><dict><key>PathState</key><dict><key>{exe}</key><true/></dict></dict>
<key>ThrottleInterval</key><integer>5</integer>
<key>ProcessType</key><string>Interactive</string>
</dict></plist>
"#,
            exe = escape(exe),
            home = escape(home)
        )
    }

    /// The requirement the copy for the sign in screen must meet besides
    /// the app's own: signed through Apple by the project's team, as the app
    /// DeskVNC Support. A copy signed ad hoc or by another team meets its
    /// own requirement, so that alone does not tell it from this app.
    pub(super) fn team_requirement(team: Option<&str>) -> Result<String> {
        let team = team.map(str::trim).filter(|t| !t.is_empty()).context(
            "This build of DeskVNC Support was not made by the DeskVNC release, so it cannot \
             set up the copy for the sign in screen. Install DeskVNC Support from the DeskVNC \
             releases, or build it with DESKVNC_TEAM_ID set to the Apple team that signs it.",
        )?;
        ensure!(
            team.len() == 10
                && team
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
            "This build of DeskVNC Support was made with {team} as its Apple team, which is not \
             a team ID, so it cannot set up the copy for the sign in screen"
        );
        Ok(format!(
            r#"anchor apple generic and certificate leaf[subject.OU] = "{team}" and identifier "{BUNDLE_ID}""#
        ))
    }

    /// Whether `requirement`, a running program's own, holds it to a
    /// certificate from Apple. An ad hoc signature gives only its own hash,
    /// and a certificate of one's own gives no Apple anchor. A requirement
    /// with a second way to meet it does not count either.
    pub(super) fn apple_anchored(requirement: &str) -> bool {
        requirement.contains("anchor apple")
            && !requirement.contains("cdhash")
            && !requirement.contains(" or ")
    }

    /// Quoted for `sh`.
    pub(super) fn quote(s: &str) -> String {
        format!("'{}'", s.replace('\'', r"'\''"))
    }

    /// The script that, run as root, copies the app at `source` to
    /// [`ROOT_APP`] and points the launchd job at `exe_name` in that copy.
    ///
    /// The script stops before it changes anything unless `requirement`,
    /// the code signature requirement of the app that asked, is anchored to
    /// Apple. The copy is checked against that requirement and against
    /// `team`, the one from [`team_requirement`], before anything runs it,
    /// and the job is written only once the copy and every folder above it belong to
    /// root and nobody else can write them. It is made beside the old copy
    /// and moved over it, so a copy that is half made never runs.
    pub(super) fn install_script(
        source: &str,
        exe_name: &str,
        requirement: &str,
        team: &str,
        home: &str,
    ) -> String {
        let exe = format!("{ROOT_APP}/Contents/MacOS/{exe_name}");
        let plist = plist();
        let body = launch_agent(&exe, home);
        format!(
            r#"set -e
umask 022
dir={dir}
app={app}
stage="$dir/.DeskVNC Support.app.partial"
plist={plist}
fail() {{ rm -rf "$stage"; echo "$1" >&2; exit 1; }}
own={own}
case "$own" in
  *cdhash*|*" or "*) fail "DeskVNC Support is not signed through Apple, so the sign in screen copy was not set up" ;;
  *"anchor apple"*) ;;
  *) fail "DeskVNC Support is not signed through Apple, so the sign in screen copy was not set up" ;;
esac
if [ -L "$dir" ] || {{ [ -e "$dir" ] && [ ! -d "$dir" ]; }}; then rm -f "$dir"; fi
mkdir -p "$dir"
chown root:wheel "$dir"
chmod 755 "$dir"
rm -rf "$stage"
ditto --noqtn {source} "$stage"
chown -R root:wheel "$stage"
chmod -R go-w "$stage"
/usr/bin/codesign --verify --deep --strict -R {requirement} "$stage" || fail "The copy for the sign in screen does not carry this app's signature, so it was not set up"
/usr/bin/codesign --verify --deep --strict -R {team} "$stage" || fail "The copy for the sign in screen is not signed by the DeskVNC team, so it was not set up"
rm -rf "$app"
mv "$stage" "$app"
for p in / /Library "/Library/Application Support" "$dir"; do
  set -- $(stat -f '%u %p' "$p")
  if [ -L "$p" ] || [ "$1" != 0 ] || [ $(( 0$2 & 022 )) -ne 0 ]; then fail "$p can be changed by others than an administrator, so the sign in screen copy was not set up"; fi
done
if [ -n "$(find "$app" \( ! -user root -o -perm -g+w -o -perm -o+w \) -print 2>/dev/null | head -1)" ]; then fail "The copy for the sign in screen can be changed by others than an administrator, so it was not set up"; fi
[ -x {exe} ] || fail "The copy for the sign in screen has no program"
cat > "$plist.partial" <<'DESKVNC_PLIST'
{body}DESKVNC_PLIST
chown root:wheel "$plist.partial"
chmod 644 "$plist.partial"
mv -f "$plist.partial" "$plist"
{firewall}"#,
            // In the same administrator step: both copies through the
            // application firewall, so macOS never asks whether they may
            // accept incoming connections.
            firewall = crate::setup::macos_firewall_script(&[ROOT_APP, source]),
            dir = quote(ROOT_DIR),
            app = quote(ROOT_APP),
            plist = quote(&plist),
            source = quote(source),
            own = quote(requirement),
            requirement = quote(&format!("={requirement}")),
            team = quote(&format!("={team}")),
            exe = quote(&exe),
        )
    }

    /// The script that, run as root, takes the job and the copy away.
    pub(super) fn uninstall_script() -> String {
        format!(
            "rm -f {plist} && rm -rf {app} {stage} && {{ rmdir {dir} 2>/dev/null || true; }}",
            plist = quote(&plist()),
            app = quote(ROOT_APP),
            stage = quote(&format!("{ROOT_DIR}/.DeskVNC Support.app.partial")),
            dir = quote(ROOT_DIR),
        )
    }

    /// The app bundle this program runs from.
    fn own_bundle(exe: &Path) -> Result<PathBuf> {
        let bundle = exe
            .ancestors()
            .nth(3)
            .filter(|b| b.extension().is_some_and(|e| e == "app"))
            .context("Open DeskVNC Support from its app to set this up")?;
        Ok(bundle.to_path_buf())
    }

    /// The code signature requirement of this running program, as macOS
    /// checked it when it started.
    fn own_requirement() -> Result<String> {
        let output = std::process::Command::new("/usr/bin/codesign")
            .args(["-d", "-r-", &std::process::id().to_string()])
            .output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        text.lines()
            .find_map(|l| l.trim().strip_prefix("designated => "))
            .map(str::to_owned)
            .filter(|_| output.status.success())
            .context(
                "This copy of DeskVNC Support is not signed, so it cannot run at the sign in screen",
            )
    }

    /// Whether this running program meets `requirement`, as macOS checks it.
    fn running_meets(requirement: &str) -> bool {
        std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "-R", &format!("={requirement}")])
            .arg(std::process::id().to_string())
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// The script that sets the copy up for the person whose home is `home`.
    fn setup(home: &str) -> Result<String> {
        ensure!(
            crate::install::translocated().is_none(),
            "Move DeskVNC Support to Applications first"
        );
        let exe = std::env::current_exe().context("This app cannot find itself")?;
        let bundle = own_bundle(&exe)?;
        let name = exe
            .file_name()
            .context("This app cannot find itself")?
            .to_string_lossy()
            .into_owned();
        let team = team_requirement(TEAM)?;
        let own = own_requirement()?;
        ensure!(
            apple_anchored(&own),
            "This copy of DeskVNC Support is not signed through Apple, so it cannot run at the sign in screen"
        );
        ensure!(
            running_meets(&team),
            "This copy of DeskVNC Support is not signed by the DeskVNC team, so it cannot run at the sign in screen"
        );
        Ok(install_script(
            &bundle.to_string_lossy(),
            &name,
            &own,
            &team,
            home,
        ))
    }

    pub fn set(on: bool) -> Result<()> {
        if !on {
            return as_admin(&uninstall_script());
        }
        let home = boundary_session::owned::person_home().context("No home folder")?;
        as_admin(&setup(&home.to_string_lossy())?)
    }

    /// `--install-login-screen` or `--uninstall-login-screen`, run with
    /// sudo from the account whose helpers should reach the sign in screen,
    /// or `--login-screen-status`, run by anyone.
    pub fn run_elevated(args: &[String]) -> Result<()> {
        let install = match args.first().map(String::as_str) {
            Some("--login-screen-status") => {
                println!("{}", status());
                return Ok(());
            }
            Some("--install-login-screen") => true,
            Some("--uninstall-login-screen") => false,
            _ => bail!("Nothing to do"),
        };
        let exe = std::env::current_exe()?;
        ensure!(
            boundary_session::owned::is_root(),
            "This needs an administrator: run sudo {} {}",
            exe.display(),
            args[0]
        );
        let script = if install {
            let user = std::env::var("SUDO_USER")
                .ok()
                .filter(|u| !u.is_empty() && u != "root")
                .context(
                    "Run this with sudo from the account whose helpers should reach the sign in screen",
                )?;
            setup(&home_of(&user)?)?
        } else {
            uninstall_script()
        };
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .status()?;
        ensure!(status.success(), "It was not set up");
        if install {
            println!("DeskVNC Support now runs at the sign in screen from {ROOT_APP}");
        } else {
            println!("DeskVNC Support no longer runs at the sign in screen");
        }
        Ok(())
    }

    /// What `--login-screen-status` prints: whether the copy at the sign in
    /// screen is set up, what it runs, and whether it should be set up again.
    fn status() -> String {
        if !enabled() {
            return "DeskVNC Support does not run at the sign in screen".into();
        }
        let program = plist_value(&plist(), "ProgramArguments.0").unwrap_or_default();
        match refresh() {
            Some(refresh) => format!("{}. It runs {program}", refresh.title()),
            None => format!(
                "DeskVNC Support runs at the sign in screen from {program}, version {}, a copy only an administrator can change",
                env!("CARGO_PKG_VERSION")
            ),
        }
    }

    /// The home folder of the account called `user`.
    fn home_of(user: &str) -> Result<String> {
        let output = std::process::Command::new("/usr/bin/dscl")
            .args([".", "-read", &format!("/Users/{user}"), "NFSHomeDirectory"])
            .output()?;
        String::from_utf8_lossy(&output.stdout)
            .split_once("NFSHomeDirectory:")
            .map(|(_, home)| home.trim().to_owned())
            .filter(|home| home.starts_with('/'))
            .context("No home folder for that account")
    }
}

#[cfg(windows)]
mod imp {
    use anyhow::{Context, Result, ensure};
    use boundary_platform::system::SERVICE;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Command;

    const NO_WINDOW: u32 = 0x0800_0000;

    pub fn enabled() -> bool {
        Command::new("sc.exe")
            .args(["query", SERVICE])
            .creation_flags(NO_WINDOW)
            .output()
            .is_ok_and(|o| o.status.success())
    }
    /// Run this app again as an administrator with `args`, after Windows
    /// asks, and wait for it.
    fn as_admin(args: &str) -> Result<()> {
        let exe = std::env::current_exe().context("This app cannot find itself")?;
        let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let script = format!(
            "$p = Start-Process -FilePath {} -ArgumentList {} -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
            quote(&exe.to_string_lossy()),
            quote(args)
        );
        let status = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .creation_flags(NO_WINDOW)
            .status()?;
        ensure!(
            status.success(),
            "Windows did not allow it, or it was cancelled"
        );
        Ok(())
    }
    pub fn set(on: bool) -> Result<()> {
        if on {
            // Setting up the sign in screen alone keeps whatever an
            // administrator chose before, and lets the app through the
            // firewall in the same step.
            let admin = installed()
                .map(|p| {
                    boundary_session::permissions::SystemTools::load(
                        &p.with_file_name(boundary_session::permissions::SystemTools::FILE),
                    )
                })
                .unwrap_or_default();
            setup(&crate::setup::Plan {
                service: true,
                firewall: true,
                admin,
            })
        } else {
            as_admin("--uninstall-service")
        }
    }
    /// Carry out `plan` as administrator, after one UAC prompt.
    pub fn setup(plan: &crate::setup::Plan) -> Result<()> {
        let owner = std::env::var("LOCALAPPDATA").context("LOCALAPPDATA is unavailable")?;
        as_admin(&format!("--setup \"{owner}\" {}", plan.encode()))
    }

    fn sc(args: &str) -> Result<bool> {
        Ok(Command::new("sc.exe")
            .raw_arg(args)
            .creation_flags(NO_WINDOW)
            .output()?
            .status
            .success())
    }
    /// Where the service runs from. A copy under Program Files, which only
    /// an administrator can change: the service runs as SYSTEM, and running
    /// a file the signed in person could replace would hand them SYSTEM.
    pub(super) fn installed() -> Result<PathBuf> {
        let base = std::env::var_os("ProgramFiles").context("No Program Files folder")?;
        Ok(PathBuf::from(base)
            .join("DeskVNC Support")
            .join("DeskVNC Support.exe"))
    }
    /// Run elevated, from [`set`].
    pub fn install(owner: &str) -> Result<()> {
        let _ = sc(&format!("stop {SERVICE}"));
        let target = installed()?;
        std::fs::create_dir_all(target.parent().context("No folder")?)?;
        let source = std::env::current_exe()?;
        if source != target {
            remove_set_aside(&target);
            // The old copy may still be running for a moment after the stop.
            let mut copied = std::fs::copy(&source, &target);
            for _ in 0..4 {
                if copied.is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
                copied = std::fs::copy(&source, &target);
            }
            if copied.is_err() {
                // The person's own app, or the copy at the secure desktop,
                // runs from this file and keeps it locked. Windows lets a
                // running program be renamed, so move it aside and put the
                // new one in its place; the next setup deletes it.
                let aside = set_aside_name(&target, std::process::id());
                std::fs::rename(&target, &aside)
                    .context("Cannot replace the app in Program Files: it is in use")?;
                copied = std::fs::copy(&source, &target);
            }
            copied.context("Cannot copy the app to Program Files")?;
        }
        let path = format!(
            "binPath= \"\\\"{}\\\" --service \\\"{owner}\\\"\"",
            target.display()
        );
        let configured = if enabled() {
            sc(&format!("config {SERVICE} {path} start= auto"))?
        } else {
            sc(&format!(
                "create {SERVICE} {path} start= auto DisplayName= \"DeskVNC Support\""
            ))?
        };
        ensure!(configured, "Windows did not accept the service");
        let _ = sc(&format!(
            "description {SERVICE} \"Lets paired helpers reach this computer before anyone signs in\""
        ));
        let _ = sc(&format!(
            "failure {SERVICE} reset= 86400 actions= restart/5000/restart/5000/restart/30000"
        ));
        sc(&format!("start {SERVICE}"))?;
        // The sign in entry starts the copy just installed from now on, not
        // the one this ran from. The person's own app repairs it too, when
        // this run is another account's.
        let _ = crate::unattended::autostart::repair();
        Ok(())
    }
    /// Where a copy that was running during an update is moved.
    pub(super) fn set_aside_name(target: &std::path::Path, pid: u32) -> PathBuf {
        target.with_file_name(format!("DeskVNC Support.old-{pid}.exe"))
    }
    /// Delete copies set aside by earlier updates that no longer run.
    fn remove_set_aside(target: &std::path::Path) {
        let Some(dir) = target.parent() else { return };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("DeskVNC Support.old-") && name.ends_with(".exe") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    /// Put `staged`, a program in the same folder, in the place of the
    /// copy the service runs. The running copy is moved aside, as Windows
    /// lets a running program be renamed, and put back if the new one cannot
    /// take its place.
    pub fn replace_installed(staged: &std::path::Path) -> Result<()> {
        let target = installed()?;
        ensure!(
            staged.parent() == target.parent(),
            "The new copy must be beside the old one"
        );
        remove_set_aside(&target);
        let aside = set_aside_name(&target, std::process::id());
        let _ = std::fs::remove_file(&aside);
        std::fs::rename(&target, &aside).context("Cannot move the running copy aside")?;
        if let Err(error) = std::fs::rename(staged, &target) {
            let _ = std::fs::rename(&aside, &target);
            return Err(error).context("Cannot put the new copy in place");
        }
        Ok(())
    }
    /// Stop the service and start it again, from a process of its own
    /// that the service started, so the new program runs.
    pub fn restart_service() -> Result<()> {
        let _ = sc(&format!("stop {SERVICE}"));
        let stopped =
            boundary_provision::instance::wait_for(std::time::Duration::from_secs(40), || {
                Command::new("sc.exe")
                    .args(["query", SERVICE])
                    .creation_flags(NO_WINDOW)
                    .output()
                    .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("STOPPED"))
            });
        ensure!(stopped, "The service did not stop");
        ensure!(
            sc(&format!("start {SERVICE}"))?,
            "The service did not start again"
        );
        Ok(())
    }
    pub fn uninstall() -> Result<()> {
        let _ = sc(&format!("stop {SERVICE}"));
        ensure!(
            sc(&format!("delete {SERVICE}"))?,
            "Windows did not remove the service"
        );
        if let Ok(owner) = std::env::var("LOCALAPPDATA") {
            crate::setup::remove_firewall(&owner);
        }
        if let Ok(target) = installed() {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let _ = std::fs::remove_file(
                target.with_file_name(boundary_session::permissions::SystemTools::FILE),
            );
            let _ = std::fs::remove_file(&target);
            remove_set_aside(&target);
            // Where the service checks a new copy before it takes it.
            let _ = std::fs::remove_dir_all(target.with_file_name("update"));
            let _ = target.parent().map(std::fs::remove_dir);
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use imp::{install, replace_installed, restart_service, setup as elevated_setup, uninstall};

/// Where the service runs from: the copy under Program Files.
#[cfg(windows)]
pub fn installed_path() -> Result<std::path::PathBuf> {
    imp::installed()
}

#[cfg(target_os = "linux")]
mod imp {
    pub use crate::service::{enabled, set};
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod imp {
    use anyhow::{Result, bail};
    pub fn enabled() -> bool {
        false
    }
    pub fn set(_: bool) -> Result<()> {
        bail!("This system has no way to start the app before sign in")
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::imp::{
        ROOT_APP, apple_anchored, install_script, launch_agent, root_only, team_requirement,
        uninstall_script,
    };

    /// What `codesign -d -r-` gives for a Developer ID release.
    const RELEASE: &str = r#"identifier "com.psmux.deskvnc.support" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */ and certificate leaf[subject.OU] = ABCDE12345"#;
    const TEAM: &str = r#"anchor apple generic and certificate leaf[subject.OU] = "ABCDE12345" and identifier "com.psmux.deskvnc.support""#;

    #[test]
    fn the_copy_must_come_from_the_release_team() {
        assert_eq!(team_requirement(Some("ABCDE12345")).unwrap(), TEAM);
        assert_eq!(team_requirement(Some(" ABCDE12345\n")).unwrap(), TEAM);
        // A build without the team, from a checkout or a fork, says so.
        for none in [None, Some(""), Some("  ")] {
            let err = team_requirement(none).unwrap_err().to_string();
            assert!(err.contains("not made by the DeskVNC release"), "{err}");
            assert!(err.contains("DESKVNC_TEAM_ID"), "{err}");
        }
        // Only a team ID goes into the requirement, never more of it.
        for odd in [
            "abcde12345",
            "ABCDE1234",
            "ABCDE123456",
            r#"ABCDE" or anchor apple"#,
            "ABCDE 2345",
        ] {
            assert!(team_requirement(Some(odd)).is_err(), "{odd}");
        }
        // macOS reads it as a requirement.
        let out = std::env::temp_dir().join(format!("team-req-{}", std::process::id()));
        let compiled = std::process::Command::new("/usr/bin/csreq")
            .arg(format!("-r={TEAM}"))
            .arg("-b")
            .arg(&out)
            .output();
        let _ = std::fs::remove_file(&out);
        if let Ok(compiled) = compiled {
            assert!(
                compiled.status.success(),
                "{}",
                String::from_utf8_lossy(&compiled.stderr)
            );
        }
    }

    #[test]
    fn only_a_signature_through_apple_counts() {
        assert!(apple_anchored(RELEASE));
        assert!(apple_anchored(
            r#"identifier "com.psmux.deskvnc.support" and anchor apple"#
        ));
        // Ad hoc: only the program's own hash.
        assert!(!apple_anchored(
            r#"cdhash H"8d2c7b5b4c5e0a3f1d6e9b2a7c4f0e1d3b5a6c7d""#
        ));
        assert!(!apple_anchored(
            r#"cdhash H"8d2c7b5b4c5e0a3f1d6e9b2a7c4f0e1d3b5a6c7d" or anchor apple generic"#
        ));
        // Ad hoc, given a requirement of its own that names the app.
        assert!(!apple_anchored(
            r#"identifier "com.psmux.deskvnc.support" or anchor apple generic"#
        ));
        // A certificate of one's own.
        assert!(!apple_anchored(
            r#"identifier "com.psmux.deskvnc.support" and certificate root = H"0123456789abcdef0123456789abcdef01234567""#
        ));
    }

    /// Runs the start of `script` with no programs to call but `rm`, which
    /// its refusal uses to clear a copy it has not made, so it can stop at a
    /// check but never change anything.
    fn run_without_programs(script: &str) -> std::process::Output {
        let bin = std::env::temp_dir().join(format!("login-bin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&bin);
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink("/bin/rm", bin.join("rm")).unwrap();
        let ran = std::process::Command::new("/bin/sh")
            .args(["-c", script])
            .env_clear()
            .env("PATH", &bin)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&bin);
        ran
    }

    #[test]
    fn the_setup_stops_for_a_copy_not_signed_through_apple() {
        let refusal = "DeskVNC Support is not signed through Apple";
        for own in [
            r#"cdhash H"8d2c7b5b4c5e0a3f1d6e9b2a7c4f0e1d3b5a6c7d""#,
            r#"identifier "com.psmux.deskvnc.support" or anchor apple generic"#,
            r#"identifier "com.psmux.deskvnc.support" and certificate root = H"0123456789abcdef0123456789abcdef01234567""#,
        ] {
            let script = install_script(
                "/Applications/DeskVNC Support.app",
                "boundary",
                own,
                TEAM,
                "/Users/someone",
            );
            sh_syntax(&script);
            let ran = run_without_programs(&script);
            assert_eq!(ran.status.code(), Some(1), "{own}");
            let err = String::from_utf8_lossy(&ran.stderr);
            assert!(err.contains(refusal), "{own}: {err}");
            // It stopped before it made or copied anything.
            assert!(!err.contains("not found"), "{own}: {err}");
            let check = script.find(refusal).unwrap();
            assert!(check < script.find("mkdir -p").unwrap());
        }
        // A release goes past that check, to the first program it calls.
        let script = install_script(
            "/Applications/DeskVNC Support.app",
            "boundary",
            RELEASE,
            TEAM,
            "/Users/someone",
        );
        let err = String::from_utf8_lossy(&run_without_programs(&script).stderr).into_owned();
        assert!(!err.contains(refusal), "{err}");
    }

    #[test]
    fn the_job_runs_the_root_copy_with_root_home() {
        let exe = format!("{ROOT_APP}/Contents/MacOS/boundary");
        let body = launch_agent(&exe, "/Users/someone");
        // What launchd runs as root is the copy only root can change, not
        // the app in Applications.
        assert!(body.contains(&format!(
            "<key>ProgramArguments</key><array><string>{exe}</string>"
        )));
        assert!(!body.contains("/Applications/"));
        // root's own home, so nothing root keeps lands in the person's, and
        // the person's home given apart.
        assert!(body.contains("<key>HOME</key><string>/var/root</string>"));
        assert!(body.contains(&format!(
            "<key>{}</key><string>/Users/someone</string>",
            boundary_session::owned::PERSON_HOME
        )));
        assert!(!body.contains("<key>HOME</key><string>/Users/someone</string>"));
    }

    fn sh_syntax(script: &str) {
        // Tests run in parallel, so each call gets its own file.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("login-script-{}-{n}.sh", std::process::id()));
        std::fs::write(&path, script).unwrap();
        let checked = std::process::Command::new("/bin/sh")
            .arg("-n")
            .arg(&path)
            .output()
            .unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(
            checked.status.success(),
            "{}\n{script}",
            String::from_utf8_lossy(&checked.stderr)
        );
    }

    #[test]
    fn the_setup_checks_the_copy_before_writing_the_job() {
        let requirement = RELEASE;
        let script = install_script(
            "/Applications/It's DeskVNC Support.app",
            "boundary",
            requirement,
            TEAM,
            "/Users/some one",
        );
        sh_syntax(&script);
        // Both copies are let through the application firewall, after the
        // job is in place, so macOS never asks about incoming connections.
        let firewall = script.find("socketfilterfw --add").unwrap();
        assert!(firewall > script.find(r#"mv -f "$plist.partial""#).unwrap());
        assert!(script.contains(&format!("--unblockapp '{ROOT_APP}'")));
        assert!(script.contains(r"--unblockapp '/Applications/It'\''s DeskVNC Support.app'"));
        // Copied whole, without quarantine, then given to root.
        assert!(
            script
                .contains(r#"ditto --noqtn '/Applications/It'\''s DeskVNC Support.app' "$stage""#)
        );
        assert!(script.contains(r#"chown -R root:wheel "$stage""#));
        // The copy must carry the signature of the app that asked.
        assert!(script.contains(&format!(
            r#"codesign --verify --deep --strict -R '={requirement}' "$stage""#
        )));
        // And the signature of the release team.
        let team = format!(r#"codesign --verify --deep --strict -R '={TEAM}' "$stage""#);
        assert!(script.contains(&team));
        assert!(script.find(&team).unwrap() < script.find(r#"mv "$stage" "$app""#).unwrap());
        assert!(script.find(&team).unwrap() < script.find(r#"rm -rf "$app""#).unwrap());
        // The job is written last, after every check.
        let job = script.find(r#"cat > "$plist.partial""#).unwrap();
        for check in [
            "codesign --verify",
            "stat -f '%u %p'",
            "! -user root",
            "[ -x ",
        ] {
            let at = script.find(check).unwrap_or_else(|| panic!("{check}"));
            assert!(at < job, "{check} comes after the job is written");
        }
        assert!(script.starts_with("set -e\n"));
        // The job as written lints.
        let body = script
            .split("<<'DESKVNC_PLIST'\n")
            .nth(1)
            .and_then(|rest| rest.split("DESKVNC_PLIST\n").next())
            .unwrap();
        assert!(body.contains(&format!("{ROOT_APP}/Contents/MacOS/boundary")));
        assert!(body.contains("<string>/Users/some one</string>"));
        let path = std::env::temp_dir().join(format!("login-job-{}.plist", std::process::id()));
        std::fs::write(&path, body).unwrap();
        let lint = std::process::Command::new("plutil")
            .arg("-lint")
            .arg(&path)
            .output();
        let _ = std::fs::remove_file(&path);
        if let Ok(lint) = lint {
            assert!(
                lint.status.success(),
                "{}",
                String::from_utf8_lossy(&lint.stdout)
            );
        }
    }

    #[test]
    fn switching_off_takes_the_copy_away() {
        let script = uninstall_script();
        sh_syntax(&script);
        assert!(
            script.contains("rm -f '/Library/LaunchAgents/com.psmux.deskvnc.support.login.plist'")
        );
        assert!(script.contains(&format!("rm -rf '{ROOT_APP}'")));
    }

    #[test]
    fn only_root_owned_paths_count() {
        use std::os::unix::fs::PermissionsExt;
        // A system program and every folder above it belong to root.
        assert!(root_only(std::path::Path::new("/usr/bin/true")).is_ok());
        // A file anyone may write does not count, whoever made it.
        let open = std::env::temp_dir().join(format!("root-only-{}", std::process::id()));
        std::fs::write(&open, "").unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(root_only(&open).is_err());
        let _ = std::fs::remove_file(&open);
        assert!(root_only(std::path::Path::new("relative")).is_err());
    }

    #[test]
    fn launch_agent_restarts_after_any_exit_and_lints() {
        let body = launch_agent(
            "/Applications/A & B.app/Contents/MacOS/x",
            "/Users/<someone>",
        );
        // A clean exit at boot must bring it back, not only a failure, but
        // only while the program is there to start.
        assert!(body.contains(
            "<key>KeepAlive</key><dict><key>PathState</key><dict>\
             <key>/Applications/A &amp; B.app/Contents/MacOS/x</key><true/></dict></dict>"
        ));
        assert!(!body.contains("SuccessfulExit"));
        assert!(!body.contains("<key>KeepAlive</key><true/>"));
        assert!(body.contains("<key>ThrottleInterval</key><integer>5</integer>"));
        assert!(body.contains("<key>LimitLoadToSessionType</key><string>LoginWindow</string>"));
        assert!(body.contains("A &amp; B.app"));
        assert!(body.contains("/Users/&lt;someone&gt;"));
        let path = std::env::temp_dir().join(format!("launch-agent-{}.plist", std::process::id()));
        std::fs::write(&path, &body).unwrap();
        let lint = std::process::Command::new("plutil")
            .arg("-lint")
            .arg(&path)
            .output();
        // How launchd reads it: the program's own path, unescaped, as the
        // condition that keeps it alive.
        let json = std::process::Command::new("plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(&path)
            .output();
        let _ = std::fs::remove_file(&path);
        if let Ok(lint) = lint {
            assert!(
                lint.status.success(),
                "{}",
                String::from_utf8_lossy(&lint.stdout)
            );
        }
        if let Ok(json) = json {
            let json = String::from_utf8_lossy(&json.stdout).replace("\\/", "/");
            assert!(
                json.contains(
                    r#""KeepAlive":{"PathState":{"/Applications/A & B.app/Contents/MacOS/x":true}}"#
                ),
                "{json}"
            );
        }
    }
}
