//! Where a helper's input goes on Windows: typed by this process, or handed
//! to the SYSTEM copy the service runs (see `secure.rs`).
//!
//! Windows drops input a program sends to a window that runs above it:
//! one opened with Run as administrator, a UAC prompt, the lock screen, or a
//! system error box that csrss.exe shows ("Application Error ... Click OK").
//! It drops it silently, so the helper saw a click go out and nothing
//! happen. Asking which window is in front before each event cannot fix
//! that: the foreground can change between the check and the event, and an
//! error box need not be the foreground window at all.
//!
//! So when the computer allows helpers into every window and the SYSTEM
//! copy is there, every event goes through it, always. It types at the
//! system's own level on whichever desktop has the input, which no window on
//! the computer is above. Only when that permission is off, or there is no
//! service, does this process type itself, and then the foreground check
//! still decides what the helper is told.
//!
//! Kept apart from the pipe so the decision can be tested anywhere.

/// What this process knows of the SYSTEM copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    /// None to ask: the service is not set up, or this is the SYSTEM copy
    /// itself, or a remote desktop session.
    Absent,
    /// A SYSTEM copy from before [`Way::Always`]: it types only where this
    /// process's own input would be dropped.
    Older,
    /// A SYSTEM copy that types every event it is given.
    Full,
}

/// What a helper may do here, as far as input goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Facts {
    /// The secure desktop has the input: a UAC prompt, the lock screen or
    /// the Ctrl+Alt+Del screen.
    pub away: bool,
    /// The helper may work on the secure desktop.
    pub secure_allowed: bool,
    /// The helper may use windows that run above this process.
    pub elevated_allowed: bool,
    pub link: Link,
}

/// Why an event is not typed at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    SecureNotAllowed,
    SecureNoService,
    ElevatedNotAllowed,
    ElevatedNoService,
}

/// Where one event goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    /// Typed by this process.
    Direct,
    /// Handed to the SYSTEM copy to type, whatever is in front.
    Always,
    /// Handed to an older SYSTEM copy, which types it only where this
    /// process's own would be dropped.
    Lent,
    Refused(Refusal),
}

/// Where an event goes. `blocked` says whether a window above this process
/// has the foreground; it is asked only when the answer matters, since it
/// opens that window's process.
pub(crate) fn route(facts: Facts, blocked: impl FnOnce() -> bool) -> Way {
    if facts.away {
        if !facts.secure_allowed {
            return Way::Refused(Refusal::SecureNotAllowed);
        }
        return match facts.link {
            Link::Absent => Way::Refused(Refusal::SecureNoService),
            Link::Older => Way::Lent,
            Link::Full => Way::Always,
        };
    }
    if facts.elevated_allowed && facts.link == Link::Full {
        return Way::Always;
    }
    if !blocked() {
        return Way::Direct;
    }
    if !facts.elevated_allowed {
        return Way::Refused(Refusal::ElevatedNotAllowed);
    }
    match facts.link {
        Link::Absent => Way::Refused(Refusal::ElevatedNoService),
        Link::Older | Link::Full => Way::Lent,
    }
}

/// Where an event goes after the SYSTEM copy could not take it on
/// [`Way::Always`]: the service stopped, or went away for a moment. The
/// helper keeps every window this process can reach rather than none.
pub(crate) fn after_failure(away: bool, blocked: impl FnOnce() -> bool) -> Option<Way> {
    if away || blocked() {
        None
    } else {
        Some(Way::Direct)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(away: bool, secure: bool, elevated: bool, link: Link) -> Facts {
        Facts {
            away,
            secure_allowed: secure,
            elevated_allowed: elevated,
            link,
        }
    }

    fn never() -> bool {
        panic!("the foreground was looked at when it did not matter")
    }

    #[test]
    fn full_access_sends_everything_through_the_system_copy() {
        // In front or not, elevated or not: no foreground check at all, so
        // nothing can race it.
        assert_eq!(
            route(facts(false, true, true, Link::Full), never),
            Way::Always
        );
        assert_eq!(
            route(facts(true, true, true, Link::Full), never),
            Way::Always
        );
        // Without the secure desktop allowed, the person's own desktop still
        // goes through it.
        assert_eq!(
            route(facts(false, false, true, Link::Full), never),
            Way::Always
        );
    }

    #[test]
    fn without_the_permission_this_process_types_and_says_why_it_cannot() {
        let f = facts(false, true, false, Link::Full);
        assert_eq!(route(f, || false), Way::Direct);
        assert_eq!(route(f, || true), Way::Refused(Refusal::ElevatedNotAllowed));
    }

    #[test]
    fn without_a_service_this_process_types_where_it_can() {
        let f = facts(false, true, true, Link::Absent);
        assert_eq!(route(f, || false), Way::Direct);
        assert_eq!(route(f, || true), Way::Refused(Refusal::ElevatedNoService));
        assert_eq!(
            route(facts(true, true, true, Link::Absent), never),
            Way::Refused(Refusal::SecureNoService)
        );
    }

    #[test]
    fn an_older_service_types_only_where_it_did_before() {
        let f = facts(false, true, true, Link::Older);
        assert_eq!(route(f, || false), Way::Direct);
        assert_eq!(route(f, || true), Way::Lent);
        assert_eq!(
            route(facts(true, true, true, Link::Older), never),
            Way::Lent
        );
    }

    #[test]
    fn the_secure_desktop_needs_its_own_permission() {
        for link in [Link::Absent, Link::Older, Link::Full] {
            assert_eq!(
                route(facts(true, false, true, link), never),
                Way::Refused(Refusal::SecureNotAllowed)
            );
        }
    }

    #[test]
    fn a_failed_hand_over_falls_back_only_where_this_process_reaches() {
        assert_eq!(after_failure(false, || false), Some(Way::Direct));
        assert_eq!(after_failure(false, || true), None);
        assert_eq!(after_failure(true, never), None);
    }
}
