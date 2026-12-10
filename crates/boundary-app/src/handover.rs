//! Passing this computer's ID between the copy at the sign in screen and
//! the app in the tray without a moment where nobody answers.
//!
//! Only one copy can answer as the machine ID at a time: two would push each
//! other off the relay. Before, the copy at the sign in screen stepped aside
//! the moment somebody signed in, and the app in the tray, started by
//! Windows from the Run key with `--background`, took up to two minutes to
//! appear. Nothing answered in between.
//!
//! Now:
//! * The service starts the app in the tray itself the moment somebody signs
//!   in (it hears of it as a session change), rather than waiting for the
//!   Run key.
//! * The copy at the sign in screen keeps answering after the sign in, as
//!   the same ID, and keeps any helper's session it is serving on the same
//!   connection until that helper leaves. It steps aside only when nobody
//!   is connected to it and the app in the tray has said it is waiting, so
//!   the ID changes hands while nobody is using it, in about the time the
//!   app takes to reach the relay.
//! * If the app in the tray never says so, as when it was never set up to
//!   start, the copy steps aside after [`GIVE_UP`] as before.
//!
//! The two talk through files in the person's data folder. The copy at the
//! sign in screen runs as SYSTEM there and only reads what the app writes,
//! and only appends to its own log, never following a link (see
//! `boundary_session::owned`).

use std::time::Duration;

/// Written by the app in the tray, with the time in milliseconds, while it
/// waits for the ID.
pub const WANTED: &str = "handover-wanted";
/// Written by the app in the tray to end a session the copy at the sign in
/// screen is serving: the time in milliseconds and the helper's key.
pub const END: &str = "sign-in-screen-end";
/// Appended to by the copy at the sign in screen: who is connected to it,
/// helpers it paired after the password, and when it stepped aside.
pub const EVENTS: &str = "sign-in-screen-events.log";

/// How fresh a [`WANTED`] note must be to count: the app writes it every
/// second while it waits.
pub const FRESH: Duration = Duration::from_secs(5);
/// How long the copy at the sign in screen goes on answering on its own
/// once the person is at their desktop, if the app never asks for the ID.
pub const GIVE_UP: Duration = Duration::from_secs(120);

/// What the copy at the sign in screen does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Go on answering.
    Serve,
    /// Stop listening, let go of the ID and end, so the app takes over.
    HandOver,
    /// End without having answered: the app holds the ID.
    Leave,
}

/// What the copy at the sign in screen sees.
#[derive(Clone, Copy, Debug, Default)]
pub struct Seen {
    /// The person is signed in and their desktop is unlocked.
    pub at_desktop: bool,
    /// This copy holds the ID.
    pub claimed: bool,
    /// Helpers it is serving now.
    pub sessions: usize,
    /// The app in the tray asked for the ID within [`FRESH`].
    pub asked: bool,
    /// How long the person has been at their desktop.
    pub at_desktop_for: Duration,
    /// A helper connected to it may use its tools, but not here, where they
    /// would run as the system account: it is better off connecting again
    /// to the app, which runs them as the person.
    pub tools_waiting: bool,
}

pub fn decide(seen: Seen) -> Step {
    if !seen.at_desktop {
        return Step::Serve;
    }
    if !seen.claimed {
        return Step::Leave;
    }
    // A helper being served keeps its connection until it leaves: moving it
    // would mean a reconnect they would see.
    // Except a helper whose tools are allowed but held back here: with the
    // app waiting, it is let go with "connection lost", so its viewer
    // connects again at once, to the app, and its tools work. A tick in
    // the person's settings is not left unhonoured after a restart.
    if seen.sessions > 0 && !(seen.asked && seen.tools_waiting) {
        return Step::Serve;
    }
    if seen.sessions > 0 {
        return Step::HandOver;
    }
    if seen.asked || seen.at_desktop_for >= GIVE_UP {
        Step::HandOver
    } else {
        Step::Serve
    }
}

/// What the service does with the copy at the sign in screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Service {
    /// Leave things as they are.
    Keep,
    /// Start it in this session.
    Start(u32),
    /// Stop the one running, as it serves a session that is no longer on
    /// the screen, then start one in this session if `Some`.
    Replace(Option<u32>),
}

/// The console as the service sees it: its session, whether somebody is
/// signed in, and whether it is locked. `running` is the session of the
/// copy the service started, while it runs.
///
/// It starts the copy while nobody is signed in or the screen is locked,
/// and never stops it for a sign in or an unlock: the copy steps aside on
/// its own once the app in the tray has the ID.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn service(console: Option<(u32, bool, bool)>, running: Option<u32>) -> Service {
    let Some((session, signed_in, locked)) = console else {
        // Between sessions, for a moment: nothing to decide yet.
        return Service::Keep;
    };
    let wanted = !signed_in || locked;
    match running {
        Some(current) if current == session => Service::Keep,
        Some(_) => Service::Replace(wanted.then_some(session)),
        None if wanted => Service::Start(session),
        None => Service::Keep,
    }
}

/// Whether the service should start the app in the tray for the person in
/// the console session now: somebody is signed in there, and it has not
/// started it for this sign in yet. `started` is the session it last
/// started it in, cleared when nobody is signed in.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn start_tray(console: Option<(u32, bool, bool)>, started: Option<u32>) -> Option<u32> {
    let (session, signed_in, _) = console?;
    (signed_in && started != Some(session)).then_some(session)
}

/// One line of [`EVENTS`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The copy started, as process `pid`. What came before is over.
    Started(u32),
    Connected {
        peer: String,
        name: String,
    },
    Ended {
        peer: String,
    },
    /// A helper used the password and should be paired with these
    /// permissions, as JSON, once the person is signed in.
    Paired {
        peer: String,
        name: String,
        permissions: String,
    },
    SteppedAside,
}

impl Event {
    /// The line written, without the time the journal puts first.
    pub fn line(&self) -> String {
        match self {
            Event::Started(pid) => format!("started {pid}"),
            Event::Connected { peer, name } => format!("connected {peer} {name}"),
            Event::Ended { peer } => format!("ended {peer}"),
            Event::Paired {
                peer,
                name,
                permissions,
            } => format!("paired {peer} {permissions} {name}"),
            Event::SteppedAside => "stepped aside".into(),
        }
    }
    /// A line as the journal wrote it: the time in seconds, then
    /// [`Event::line`].
    pub fn parse(line: &str) -> Option<(u64, Event)> {
        let (time, rest) = line.split_once(' ')?;
        let time = time.parse().ok()?;
        let (word, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let event = match word {
            "started" => Event::Started(rest.trim().parse().ok()?),
            "connected" => {
                let (peer, name) = rest.split_once(' ')?;
                Event::Connected {
                    peer: peer.into(),
                    name: name.into(),
                }
            }
            "ended" => Event::Ended {
                peer: rest.trim().into(),
            },
            "paired" => {
                let (peer, rest) = rest.split_once(' ')?;
                // The permissions are JSON with no spaces in them.
                let (permissions, name) = rest.split_once(' ')?;
                Event::Paired {
                    peer: peer.into(),
                    name: name.into(),
                    permissions: permissions.into(),
                }
            }
            "stepped" if rest == "aside" => Event::SteppedAside,
            _ => return None,
        };
        Some((time, event))
    }
}

/// The helpers the copy at the sign in screen is serving now, by key and
/// name, from its events: those connected since it last started and not
/// ended. Nothing once it stepped aside.
pub fn serving(log: &str) -> Vec<(String, String)> {
    let mut now: Vec<(String, String)> = Vec::new();
    for (_, event) in log.lines().filter_map(Event::parse) {
        match event {
            Event::Started(_) | Event::SteppedAside => now.clear(),
            Event::Connected { peer, name } => {
                now.retain(|(p, _)| *p != peer);
                now.push((peer, name));
            }
            Event::Ended { peer } => now.retain(|(p, _)| *p != peer),
            Event::Paired { .. } => {}
        }
    }
    now
}

/// Helpers paired at the sign in screen after `after` (seconds), for the app
/// to save: key, name and permissions as JSON.
pub fn paired_since(log: &str, after: u64) -> Vec<(u64, String, String, String)> {
    log.lines()
        .filter_map(Event::parse)
        .filter_map(|(time, event)| match event {
            Event::Paired {
                peer,
                name,
                permissions,
            } if time > after => Some((time, peer, name, permissions)),
            _ => None,
        })
        .collect()
}

/// A note written with the time in milliseconds, as [`WANTED`] and [`END`]
/// are, and whether it is younger than `fresh` at `now`.
pub fn fresh(note: &str, now_ms: u64, fresh: Duration) -> bool {
    note.split_whitespace()
        .next()
        .and_then(|t| t.parse::<u64>().ok())
        .is_some_and(|at| at <= now_ms && now_ms - at < fresh.as_millis() as u64)
}

/// The helper an [`END`] note asks to end, and when it was written.
pub fn end_request(note: &str) -> Option<(u64, String)> {
    let mut words = note.split_whitespace();
    let at = words.next()?.parse().ok()?;
    let peer = words.next()?;
    Some((at, peer.to_string()))
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen() -> Seen {
        Seen {
            at_desktop: true,
            claimed: true,
            ..Seen::default()
        }
    }

    #[test]
    fn the_copy_keeps_answering_until_the_app_asks_and_nobody_is_connected() {
        // The sign in screen, or locked: always answer.
        assert_eq!(
            decide(Seen {
                at_desktop: false,
                ..seen()
            }),
            Step::Serve
        );
        // Signed in, the app not there yet: go on answering.
        assert_eq!(decide(seen()), Step::Serve);
        // The app asks: hand over.
        assert_eq!(
            decide(Seen {
                asked: true,
                ..seen()
            }),
            Step::HandOver
        );
        // Not while a helper is connected: they keep their connection.
        assert_eq!(
            decide(Seen {
                asked: true,
                sessions: 1,
                ..seen()
            }),
            Step::Serve
        );
        // A helper whose tools wait for the app is handed over, so its
        // tools work as soon as the app answers.
        assert_eq!(
            decide(Seen {
                asked: true,
                sessions: 1,
                tools_waiting: true,
                ..seen()
            }),
            Step::HandOver
        );
        // Not before the app is there to take it.
        assert_eq!(
            decide(Seen {
                sessions: 1,
                tools_waiting: true,
                ..seen()
            }),
            Step::Serve
        );
        // The app never came: step aside after a while anyway.
        assert_eq!(
            decide(Seen {
                at_desktop_for: GIVE_UP,
                ..seen()
            }),
            Step::HandOver
        );
        // Never got the ID: the app has it.
        assert_eq!(
            decide(Seen {
                claimed: false,
                ..seen()
            }),
            Step::Leave
        );
    }

    #[test]
    fn the_service_never_stops_the_copy_for_a_sign_in() {
        // Nobody signed in: start it.
        assert_eq!(service(Some((1, false, false)), None), Service::Start(1));
        // Locked: start it.
        assert_eq!(service(Some((1, true, true)), None), Service::Start(1));
        // Signed in and running: keep it, it steps aside by itself.
        assert_eq!(service(Some((1, true, false)), Some(1)), Service::Keep);
        // Signed in, not running: nothing to start.
        assert_eq!(service(Some((1, true, false)), None), Service::Keep);
        // The console moved to another session (switch user).
        assert_eq!(
            service(Some((2, false, false)), Some(1)),
            Service::Replace(Some(2))
        );
        assert_eq!(
            service(Some((2, true, false)), Some(1)),
            Service::Replace(None)
        );
        // Between sessions: wait.
        assert_eq!(service(None, Some(1)), Service::Keep);
    }

    #[test]
    fn the_app_is_started_once_per_sign_in() {
        assert_eq!(start_tray(Some((1, true, false)), None), Some(1));
        assert_eq!(start_tray(Some((1, true, true)), None), Some(1));
        assert_eq!(start_tray(Some((1, true, false)), Some(1)), None);
        assert_eq!(start_tray(Some((1, false, false)), None), None);
        assert_eq!(start_tray(Some((3, true, false)), Some(1)), Some(3));
        assert_eq!(start_tray(None, None), None);
    }

    #[test]
    fn events_round_trip_and_say_who_is_connected() {
        let events = [
            Event::Started(42),
            Event::Connected {
                peer: "ab12".into(),
                name: "Sam Lee".into(),
            },
            Event::Paired {
                peer: "cd34".into(),
                name: "Kim".into(),
                permissions: r#"{"control":true,"tools":false}"#.into(),
            },
            Event::Ended {
                peer: "ab12".into(),
            },
            Event::SteppedAside,
        ];
        for (i, event) in events.iter().enumerate() {
            let line = format!("{} {}", 100 + i, event.line());
            assert_eq!(Event::parse(&line), Some((100 + i as u64, event.clone())));
        }
        let log = "1 started 7\n2 connected ab12 Sam Lee\n3 connected cd34 Kim\n4 ended cd34\nnot a line\n";
        assert_eq!(serving(log), [("ab12".to_string(), "Sam Lee".to_string())]);
        // A copy that started again, or stepped aside, serves nobody.
        assert!(serving(&format!("{log}5 started 8\n")).is_empty());
        assert!(serving(&format!("{log}5 stepped aside\n")).is_empty());
        let log = "1 paired ab12 {\"control\":true} Sam\n9 paired cd34 {} Kim\n";
        let got = paired_since(log, 1);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, "cd34");
        assert_eq!(got[0].3, "{}");
    }

    #[test]
    fn notes_count_only_while_fresh() {
        assert!(fresh("1000", 1500, FRESH));
        assert!(!fresh("1000", 1000 + 5000, FRESH));
        assert!(!fresh("2000", 1000, FRESH));
        assert!(!fresh("", 1000, FRESH));
        assert_eq!(end_request("1234 ab12"), Some((1234, "ab12".into())));
        assert_eq!(end_request("1234"), None);
    }
}
