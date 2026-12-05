use std::time::Instant;

use remote_core::{ProtocolEvent, ProtocolKind, SessionEvent, SessionState};
use remote_session::facts::{SessionFacts, ToolConsent};

#[test]
fn desktop_geometry_and_state_follow_driver_events() {
    let mut facts = SessionFacts::default();
    let now = Instant::now();
    assert_eq!(facts.state, SessionState::Idle);
    assert_eq!(facts.size, None);

    for (width, height) in [(1280, 720), (1920, 1080)] {
        facts.observe(
            ProtocolKind::Vnc,
            &SessionEvent::DesktopResize { width, height },
            now,
        );
        assert_eq!(facts.size, Some((width, height)));
    }
    facts.observe(
        ProtocolKind::Vnc,
        &SessionEvent::StateChanged(SessionState::Connected),
        now,
    );
    assert_eq!(facts.state, SessionState::Connected);
}

#[test]
fn boundary_permissions_and_clipboard_are_reset_before_reconnect() {
    let mut facts = SessionFacts::default();
    let kind = ProtocolKind::Boundary;
    let now = Instant::now();
    let clip = SessionEvent::ClipboardText("fixture clipboard".into());
    let consent = SessionEvent::Protocol(ProtocolEvent::Boundary {
        control: true,
        tools: true,
    });
    let read_only = SessionEvent::Protocol(ProtocolEvent::BoundaryClipboard {
        write: false,
        read: true,
    });

    facts.observe(kind, &clip, now);
    assert!(facts.remote_clipboard.is_none());
    assert_eq!(facts.observe(kind, &consent, now), ToolConsent::Granted);
    assert_eq!(facts.observe(kind, &consent, now), ToolConsent::Unchanged);
    facts.observe(kind, &read_only, now);
    assert!(facts.clipboard_readable(kind));
    assert!(!facts.clipboard_writable(kind));
    facts.observe(kind, &clip, now);
    let sample = facts.remote_clipboard.as_ref().unwrap();
    assert_eq!(sample.text.as_ref(), "fixture clipboard");
    assert_eq!((sample.seq, sample.at), (1, now));
    assert!(!format!("{facts:?}").contains("fixture clipboard"));

    facts.observe(
        kind,
        &SessionEvent::Protocol(ProtocolEvent::BoundaryClipboard {
            write: true,
            read: false,
        }),
        now,
    );
    assert!(facts.remote_clipboard.is_none());
    facts.observe(kind, &read_only, now);
    assert!(facts.remote_clipboard.is_none());

    let reconnecting = SessionState::Reconnecting {
        attempt: 1,
        next_retry_ms: 100,
        reason: "fixture connection ended".into(),
    };
    assert_eq!(
        facts.observe(kind, &SessionEvent::StateChanged(reconnecting), now),
        ToolConsent::Revoked
    );
    assert_eq!(facts.control, None);
    assert!(!facts.tools);
    assert!(!facts.clipboard_readable(kind));
    assert!(!facts.clipboard_writable(kind));
    facts.observe(kind, &clip, now);
    assert!(facts.remote_clipboard.is_none());

    facts.observe(kind, &read_only, now);
    facts.observe(kind, &clip, now);
    assert_eq!(facts.remote_clipboard.unwrap().seq, 2);
}
