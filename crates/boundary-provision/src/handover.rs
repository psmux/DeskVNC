//! The files the copy at the sign in screen and the app in the tray pass
//! this computer's ID through, read by DeskVNC Support and by DeskVNC's
//! Get help alike. What each side does with them is in `boundary`'s
//! handover.rs.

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

/// Written by the app in the tray to answer a question the copy at the
/// sign in screen passed on ([`Event::Asking`]): see [`Answer`].
pub const ANSWER: &str = "sign-in-screen-answer";

/// Written by DeskVNC, with the time in milliseconds, every second while it
/// runs and can put the service's questions to the person ([`Event::Asking`]).
/// While it is fresh, DeskVNC Support's app in the tray leaves them to it,
/// so only one window asks.
pub const VIEWER_ASKS: &str = "viewer-asks";

/// How fresh a [`WANTED`] note must be to count: the app writes it every
/// second while it waits.
pub const FRESH: Duration = Duration::from_secs(5);

/// Where the copy at the sign in screen notes each command a helper ran
/// as the system account.
pub const SYSTEM_COMMANDS_LOG: &str = "system-commands.log";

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
    /// A helper who is not paired is waiting, and the person signed in is
    /// to be asked about them in the app in the tray, which answers in
    /// [`ANSWER`]. `id` tells one question from the next.
    Asking {
        id: u64,
        peer: String,
        /// The helper offers tools, so the person can be asked about them.
        tools: bool,
        /// The helper can carry clipboard text.
        clipboard: bool,
        name: String,
    },
    /// The question `id` is over: answered, or the helper left or waited
    /// too long. The app takes its window down.
    Settled {
        id: u64,
    },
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
            Event::Asking {
                id,
                peer,
                tools,
                clipboard,
                name,
            } => format!(
                "asking {id} {} {}{} {}",
                peer.replace(char::is_whitespace, ""),
                u8::from(*tools),
                u8::from(*clipboard),
                // A helper names itself. The listener refuses a name with a
                // line break in it already; one here would forge a line.
                name.replace(char::is_control, " ")
            ),
            Event::Settled { id } => format!("settled {id}"),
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
            "asking" => {
                let (id, rest) = rest.split_once(' ')?;
                let (peer, rest) = rest.split_once(' ')?;
                let (offers, name) = rest.split_once(' ')?;
                let mut offers = offers.chars();
                let (tools, clipboard) = (offers.next()?, offers.next()?);
                Event::Asking {
                    id: id.parse().ok()?,
                    peer: peer.into(),
                    tools: tools == '1',
                    clipboard: clipboard == '1',
                    name: name.into(),
                }
            }
            "settled" => Event::Settled {
                id: rest.trim().parse().ok()?,
            },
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
            Event::Paired { .. } | Event::Asking { .. } | Event::Settled { .. } => {}
        }
    }
    now
}

/// A question the copy at the sign in screen passed on, still open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asking {
    /// When it was asked, in seconds.
    pub at: u64,
    pub id: u64,
    pub peer: String,
    pub tools: bool,
    pub clipboard: bool,
    pub name: String,
}

/// The questions still open in the events: asked since that copy last
/// started and not settled. A copy that started again, or stepped aside,
/// took its helpers' connections with it, so their questions are over too.
pub fn asking(log: &str) -> Vec<Asking> {
    let mut open: Vec<Asking> = Vec::new();
    for (at, event) in log.lines().filter_map(Event::parse) {
        match event {
            Event::Started(_) | Event::SteppedAside => open.clear(),
            Event::Asking {
                id,
                peer,
                tools,
                clipboard,
                name,
            } => open.push(Asking {
                at,
                id,
                peer,
                tools,
                clipboard,
                name,
            }),
            Event::Settled { id } => open.retain(|a| a.id != id),
            _ => {}
        }
    }
    open
}

/// What the person said about a helper the copy at the sign in screen
/// asked about, as the app in the tray writes it to [`ANSWER`]. Pairing is
/// not in it: the app saves that itself, as this copy never writes the
/// person's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub id: u64,
    /// `None` declines; `Some(true)` allows control, `Some(false)` viewing.
    pub control: Option<bool>,
    pub tools: bool,
    pub clipboard: bool,
}

impl Answer {
    /// The note, with the time in milliseconds first as the others have.
    pub fn note(&self, now_ms: u64) -> String {
        let approval = match self.control {
            None => "deny",
            Some(true) => "control",
            Some(false) => "view",
        };
        format!(
            "{now_ms} {} {approval} {}{}",
            self.id,
            u8::from(self.tools),
            u8::from(self.clipboard)
        )
    }
    pub fn parse(note: &str) -> Option<Answer> {
        let mut words = note.split_whitespace();
        let _at: u64 = words.next()?.parse().ok()?;
        let id = words.next()?.parse().ok()?;
        let control = match words.next()? {
            "deny" => None,
            "control" => Some(true),
            "view" => Some(false),
            _ => return None,
        };
        let mut offers = words.next()?.chars();
        let (tools, clipboard) = (offers.next()?, offers.next()?);
        Some(Answer {
            id,
            control,
            tools: tools == '1',
            clipboard: clipboard == '1',
        })
    }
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

    fn lines(events: &[(u64, Event)]) -> String {
        events
            .iter()
            .map(|(at, e)| format!("{at} {}\n", e.line()))
            .collect()
    }

    #[test]
    fn a_question_reads_back_as_written() {
        let asking = Event::Asking {
            id: 1_734_500_000_123,
            peer: "ab12".into(),
            tools: true,
            clipboard: false,
            name: "Sam at the desk".into(),
        };
        assert_eq!(
            Event::parse(&format!("5 {}", asking.line())),
            Some((5, asking))
        );
        let settled = Event::Settled { id: 7 };
        assert_eq!(
            Event::parse(&format!("6 {}", settled.line())),
            Some((6, settled))
        );
    }

    #[test]
    fn only_open_questions_are_asked() {
        let ask = |id| Event::Asking {
            id,
            peer: format!("p{id}"),
            tools: false,
            clipboard: true,
            name: "helper".into(),
        };
        let log = lines(&[
            (1, ask(1)),
            (2, Event::Started(9)),
            (3, ask(2)),
            (4, ask(3)),
            (5, Event::Settled { id: 2 }),
            (
                6,
                Event::Connected {
                    peer: "p3".into(),
                    name: "helper".into(),
                },
            ),
        ]);
        let open = asking(&log);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, 3);
        assert_eq!(open[0].at, 4);
        assert!(open[0].clipboard && !open[0].tools);
        // A question does not count as somebody being served.
        assert_eq!(serving(&log), vec![("p3".into(), "helper".into())]);
        // Stepping aside ends every question with it.
        let log = format!("{log}{}", lines(&[(7, Event::SteppedAside)]));
        assert!(asking(&log).is_empty());
    }

    #[test]
    fn an_answer_reads_back_as_written() {
        for control in [None, Some(true), Some(false)] {
            let answer = Answer {
                id: 42,
                control,
                tools: true,
                clipboard: false,
            };
            assert_eq!(Answer::parse(&answer.note(1000)), Some(answer));
        }
        assert_eq!(Answer::parse("1000 42 maybe 10"), None);
        assert_eq!(Answer::parse(""), None);
    }
}
