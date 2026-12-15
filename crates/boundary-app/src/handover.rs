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
//!   Run key. Should that app end while nobody else answers, the service
//!   starts it again, waiting longer each time ([`Tray`]).
//! * The copy at the sign in screen keeps answering after the sign in, as
//!   the same ID, and keeps any helper's session it is serving on the same
//!   connection until that helper leaves. It steps aside only when nobody
//!   is connected to it and the app in the tray has said within [`FRESH`]
//!   that it is waiting, so the ID changes hands while nobody is using it,
//!   in about the time the app takes to reach the relay. It no longer steps
//!   aside after a while on its own: when the app never came, that left
//!   nobody answering at all.
//! * With "Keep this computer reachable through the service" on, which is
//!   the default, the service runs this copy in the console session at all
//!   times, before and after sign in, locked or not. It never steps aside
//!   and the app never asks for the ID: the copy has every feature the app
//!   has and runs helpers' commands and files as the person signed in
//!   (`boundary_session::unattended::listen_from_service`). The app stays
//!   the person's window on it: settings, invitations, who is connected.
//! * The service watches the claim on the ID while somebody is at their
//!   desktop. When nobody has held it for [`UNANSWERED`], as when the app
//!   was closed, crashed or lost a fight with a second copy of itself, it
//!   starts the copy at the sign in screen again ([`Watchdog`]).
//!
//! The two talk through files in the person's data folder. The copy at the
//! sign in screen runs as SYSTEM there and only reads what the app writes,
//! and only appends to its own log, never following a link (see
//! `boundary_session::owned`).

use std::time::Duration;

pub use boundary_provision::handover::*;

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
    /// "Keep this computer reachable through the service" is on.
    pub keep: bool,
    /// With hand over, a helper connected to it may use its tools, but not
    /// here, where they would run as the system account: it is better off
    /// connecting again to the app, which runs them as the person.
    pub tools_waiting: bool,
}

pub fn decide(seen: Seen) -> Step {
    if !seen.at_desktop {
        return Step::Serve;
    }
    if !seen.claimed {
        return Step::Leave;
    }
    // With the service answering, which is the default, it never steps
    // aside: it runs helpers' commands and files as the person itself.
    if seen.keep {
        return Step::Serve;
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
    // Only for an app that is there to take the ID. Stepping aside for one
    // that never asked left the computer with nobody answering.
    if seen.asked {
        Step::HandOver
    } else {
        Step::Serve
    }
}

/// Whether the app in the tray, finding the ID held, asks for it: never
/// while the service answers for this computer (`keep`), which it does
/// with every feature the app has.
pub fn ask(keep: bool) -> bool {
    !keep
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
/// its own once the app in the tray has the ID. While somebody is at their
/// desktop, [`Watchdog`] says when to start it again.
///
/// With `keep`, the service answers for this computer at all times, so
/// the copy runs in the console session whoever is signed in.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn service(console: Option<(u32, bool, bool)>, running: Option<u32>, keep: bool) -> Service {
    let Some((session, signed_in, locked)) = console else {
        // Between sessions, for a moment: nothing to decide yet.
        return Service::Keep;
    };
    // While the service answers for this computer (`keep`), always.
    let wanted = keep || !signed_in || locked;
    match running {
        Some(current) if current == session => Service::Keep,
        Some(_) => Service::Replace(wanted.then_some(session)),
        None if wanted => Service::Start(session),
        None => Service::Keep,
    }
}

/// How long nobody may hold the claim on the ID while somebody is at their
/// desktop before the service starts the copy at the sign in screen again.
pub const UNANSWERED: Duration = Duration::from_secs(15);

/// The service's watch on whether anybody answers as this computer while
/// somebody is signed in and unlocked. Times are on any clock that only
/// goes forward, passed in.
#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Watchdog {
    /// Since when nobody has held the claim, as far as this has seen.
    free_since: Option<Duration>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Watchdog {
    /// Whether to start the copy at the sign in screen now. `held` is
    /// whether anybody holds the claim, and `copy` whether the copy the
    /// service started is running.
    pub fn tick(&mut self, now: Duration, at_desktop: bool, held: bool, copy: bool) -> bool {
        if !at_desktop || held || copy {
            self.free_since = None;
            return false;
        }
        let since = *self.free_since.get_or_insert(now);
        if now.saturating_sub(since) >= UNANSWERED {
            self.free_since = None;
            true
        } else {
            false
        }
    }
}

/// How long the service waits before it starts the app in the tray again
/// the first time. Each time after, it waits twice as long, at most
/// [`TRAY_MAX_WAIT`].
#[cfg_attr(not(windows), allow(dead_code))]
pub const TRAY_FIRST_WAIT: Duration = Duration::from_secs(30);
pub const TRAY_MAX_WAIT: Duration = Duration::from_secs(600);

/// The app in the tray the service starts for the person signed in.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Tray {
    /// The session it was started in, for this sign in.
    session: Option<u32>,
    /// How long to wait before the next start.
    wait: Duration,
    /// When it may be started again, once it was seen gone.
    again_at: Option<Duration>,
}

impl Default for Tray {
    fn default() -> Self {
        Self {
            session: None,
            wait: TRAY_FIRST_WAIT,
            again_at: None,
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Tray {
    /// The session to start the app in now, if any. `console` is as for
    /// [`service`], `running` whether the app the service started still
    /// runs, and `held` whether anybody holds the claim on the ID.
    ///
    /// It starts the app once at each sign in. Should that app end while
    /// nobody holds the claim, it starts it again after
    /// [`TRAY_FIRST_WAIT`], then waits twice as long each time. Another copy
    /// holding the claim, from the Run key or the copy at the sign in
    /// screen, answers meanwhile, so the app is not started over it.
    pub fn tick(
        &mut self,
        now: Duration,
        console: Option<(u32, bool, bool)>,
        running: bool,
        held: bool,
    ) -> Option<u32> {
        let (session, signed_in, _) = console?;
        if !signed_in {
            *self = Self::default();
            return None;
        }
        if self.session != Some(session) {
            *self = Self {
                session: Some(session),
                ..Self::default()
            };
            return Some(session);
        }
        if running || held {
            self.again_at = None;
            return None;
        }
        let at = *self.again_at.get_or_insert(now + self.wait);
        if now < at {
            return None;
        }
        self.again_at = None;
        self.wait = (self.wait * 2).min(TRAY_MAX_WAIT);
        Some(session)
    }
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
    fn the_copy_never_steps_aside_for_an_app_that_never_asked() {
        // However long the person has been at their desktop: before, it
        // stepped aside after two minutes and nobody answered.
        for _ in 0..3 {
            assert_eq!(decide(seen()), Step::Serve);
        }
        // An old note does not count: the caller passes `asked` only when
        // the note is within FRESH.
        assert!(!fresh("1000", 1000 + 120_000, FRESH));
    }

    #[test]
    fn the_service_mode_never_hands_over_even_when_tools_wait() {
        let keep = Seen {
            keep: true,
            ..seen()
        };
        for asked in [false, true] {
            for sessions in [0, 1] {
                for tools_waiting in [false, true] {
                    assert_eq!(
                        decide(Seen {
                            asked,
                            sessions,
                            tools_waiting,
                            ..keep
                        }),
                        Step::Serve
                    );
                }
            }
        }
        // The app never asks for the ID while the service answers.
        assert!(!ask(true));
        assert!(ask(false));
    }

    #[test]
    fn in_service_mode_the_copy_runs_in_the_console_session_at_all_times() {
        // Signed in and unlocked: start it, and keep it.
        assert_eq!(
            service(Some((1, true, false)), None, true),
            Service::Start(1)
        );
        assert_eq!(
            service(Some((1, true, false)), Some(1), true),
            Service::Keep
        );
        // Signing out or switching user moves it to the new session.
        assert_eq!(
            service(Some((2, true, false)), Some(1), true),
            Service::Replace(Some(2))
        );
        assert_eq!(
            service(Some((2, false, false)), Some(1), true),
            Service::Replace(Some(2))
        );
    }

    #[test]
    fn the_service_never_stops_the_copy_for_a_sign_in() {
        // Nobody signed in: start it.
        assert_eq!(
            service(Some((1, false, false)), None, false),
            Service::Start(1)
        );
        // Locked: start it.
        assert_eq!(
            service(Some((1, true, true)), None, false),
            Service::Start(1)
        );
        // Signed in and running: keep it, it steps aside by itself.
        assert_eq!(
            service(Some((1, true, false)), Some(1), false),
            Service::Keep
        );
        // Signed in, not running: nothing to start here; the watchdog
        // decides that.
        assert_eq!(service(Some((1, true, false)), None, false), Service::Keep);
        // The console moved to another session (switch user).
        assert_eq!(
            service(Some((2, false, false)), Some(1), false),
            Service::Replace(Some(2))
        );
        assert_eq!(
            service(Some((2, true, false)), Some(1), false),
            Service::Replace(None)
        );
        // Between sessions: wait.
        assert_eq!(service(None, Some(1), false), Service::Keep);
    }

    fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    #[test]
    fn the_watchdog_starts_the_copy_after_nobody_answers_for_a_while() {
        let mut dog = Watchdog::default();
        // Somebody holds the claim: nothing to do.
        assert!(!dog.tick(s(0), true, true, false));
        // Free from 10 s on.
        assert!(!dog.tick(s(10), true, false, false));
        assert!(!dog.tick(s(24), true, false, false));
        assert!(dog.tick(s(25), true, false, false));
        // Started: it counts afresh.
        assert!(!dog.tick(s(26), true, false, false));
        assert!(!dog.tick(s(40), true, false, false));
        assert!(dog.tick(s(41), true, false, false));
        // Held again for a moment: the 15 s start over.
        assert!(!dog.tick(s(50), true, false, false));
        assert!(!dog.tick(s(60), true, true, false));
        assert!(!dog.tick(s(61), true, false, false));
        assert!(!dog.tick(s(75), true, false, false));
        assert!(dog.tick(s(76), true, false, false));
        // The copy the service started is running, perhaps still waiting
        // for the claim: leave it.
        assert!(!dog.tick(s(100), true, false, true));
        assert!(!dog.tick(s(200), true, false, true));
        // Not at the desktop: the service starts it there anyway.
        assert!(!dog.tick(s(300), false, false, false));
        assert!(!dog.tick(s(400), false, false, false));
    }

    #[test]
    fn the_app_is_started_at_each_sign_in_and_again_when_it_ends() {
        let mut tray = Tray::default();
        let on = Some((1, true, false));
        assert_eq!(tray.tick(s(0), None, false, false), None);
        assert_eq!(tray.tick(s(0), Some((1, false, false)), false, false), None);
        // Signed in: start it once.
        assert_eq!(tray.tick(s(1), on, false, false), Some(1));
        assert_eq!(tray.tick(s(2), on, true, true), None);
        // It ended, but another copy holds the claim: leave it.
        assert_eq!(tray.tick(s(100), on, false, true), None);
        assert_eq!(tray.tick(s(500), on, false, true), None);
        // Nobody holds it: again after 30 s, then 60 s, then 120 s.
        assert_eq!(tray.tick(s(1000), on, false, false), None);
        assert_eq!(tray.tick(s(1029), on, false, false), None);
        assert_eq!(tray.tick(s(1030), on, false, false), Some(1));
        assert_eq!(tray.tick(s(1031), on, false, false), None);
        assert_eq!(tray.tick(s(1090), on, false, false), None);
        assert_eq!(tray.tick(s(1091), on, false, false), Some(1));
        assert_eq!(tray.tick(s(1092), on, false, false), None);
        assert_eq!(tray.tick(s(1212), on, false, false), Some(1));
        // Never more than ten minutes apart.
        let mut now = 2000;
        for _ in 0..10 {
            while tray.tick(s(now), on, false, false).is_none() {
                now += 1;
            }
            now += 1;
        }
        let from = now;
        while tray.tick(s(now), on, false, false).is_none() {
            now += 1;
        }
        assert_eq!(now - from, 600);
        // Locked: still signed in, nothing new.
        assert_eq!(
            tray.tick(s(now + 1), Some((1, true, true)), true, true),
            None
        );
        // Signed out, then in again: started at once, waits start over.
        assert_eq!(
            tray.tick(s(now + 2), Some((1, false, false)), false, false),
            None
        );
        assert_eq!(tray.tick(s(now + 3), on, false, false), Some(1));
        assert_eq!(tray.tick(s(now + 4), on, false, false), None);
        assert_eq!(tray.tick(s(now + 34), on, false, false), Some(1));
        // Another session in the console (switch user): started there.
        assert_eq!(
            tray.tick(s(now + 40), Some((3, true, false)), false, false),
            Some(3)
        );
    }

    /// Two copies of the app: the one the service started (elevated) and
    /// the one from the Run key. The takeover between them fails and both
    /// end. Before, nothing answered until the next lock or sign out.
    #[test]
    fn two_copies_that_both_end_never_leave_nobody_answering() {
        let mut dog = Watchdog::default();
        let mut tray = Tray::default();
        let on = Some((1, true, false));
        // At sign in the copy at the sign in screen holds the claim.
        assert_eq!(tray.tick(s(0), on, false, true), Some(1));
        assert!(!dog.tick(s(0), true, true, true));
        // It hands over to the app the service started, and ends.
        assert!(!dog.tick(s(5), true, true, false));
        assert_eq!(tray.tick(s(5), on, true, true), None);
        // The Run key copy starts, fails to end the elevated one and leaves;
        // the elevated one was ended by it. Nobody holds the claim now.
        let mut answered_by = None;
        for t in 10..200 {
            let held = answered_by.is_some();
            if dog.tick(s(t), true, held, false) {
                // The copy at the sign in screen answers again.
                answered_by = Some(t);
            }
            let _ = tray.tick(s(t), on, false, held);
        }
        // Within the 15 s the watchdog allows, never longer.
        assert_eq!(answered_by, Some(25));
        // The other order: the app the service started is ended, the Run
        // key copy ends too. The app is started again after 30 s, and the
        // watchdog had the copy answering long before.
        let mut dog = Watchdog::default();
        let mut tray = Tray::default();
        assert_eq!(tray.tick(s(0), on, true, true), Some(1));
        let mut copy = None;
        let mut app = None;
        for t in 1..100 {
            if copy.is_none() && dog.tick(s(t), true, false, false) {
                copy = Some(t);
            }
            if app.is_none() && tray.tick(s(t), on, false, false).is_some() {
                app = Some(t);
            }
        }
        assert_eq!(copy, Some(16));
        assert_eq!(app, Some(31));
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
