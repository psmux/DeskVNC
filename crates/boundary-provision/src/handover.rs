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

/// How fresh a [`WANTED`] note must be to count: the app writes it every
/// second while it waits.
pub const FRESH: Duration = Duration::from_secs(5);
/// How long the copy at the sign in screen goes on answering on its own
/// once the person is at their desktop, if the app never asks for the ID.
pub const GIVE_UP: Duration = Duration::from_secs(120);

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
