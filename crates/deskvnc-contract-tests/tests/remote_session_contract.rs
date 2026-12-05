use std::{sync::Arc, time::Duration};

use remote_core::{
    credentials::{CredentialKind, CredentialRequest},
    driver::TrySendFailed,
    ClientCommand, ConnectOptions, DecodedRect, OptionsMismatch, ProtocolDriver, ProtocolKind,
    Rect, RectPayload, SessionEvent, SessionHandle, SessionState,
};
use remote_session::{
    credentials::{rdp_login_name, reprompt_after_failure, CredentialPrompt},
    extend_frame_batch, start_session, DriverRegistry,
};
use remote_video_render::Framebuffer;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct TestDriver;

#[tokio::test]
async fn frame_batch_combines_separately_delivered_strips_before_resize() {
    let (sender, mut events) = mpsc::channel(8);
    let strip = |y, red| {
        let rect = Rect::new(0, y, 2, 1);
        SessionEvent::FramebufferUpdate {
            rects: vec![DecodedRect {
                rect,
                payload: RectPayload::Rgba([red, 0, 0, 255].repeat(2)),
            }],
            damage: rect,
        }
    };
    sender.send(strip(0, 200)).await.unwrap();
    let SessionEvent::FramebufferUpdate { rects, mut damage } = events.recv().await.unwrap() else {
        panic!("initial strip expected");
    };
    let mut image = Framebuffer::new(2, 2);
    image.apply(&rects[0]).unwrap();
    assert_eq!(image.as_rgba()[8], 0);

    let collect = extend_frame_batch(&mut events, 3, Duration::from_secs(1), |rects, rect| {
        for update in rects {
            image.apply(update).unwrap();
        }
        damage = damage.union(&rect);
    });
    let send_rest = async {
        tokio::task::yield_now().await;
        sender.send(strip(1, 200)).await.unwrap();
        sender
            .send(SessionEvent::DesktopResize {
                width: 4,
                height: 2,
            })
            .await
            .unwrap();
        sender.send(strip(1, 30)).await.unwrap();
    };
    let (barrier, ()) = tokio::join!(collect, send_rest);
    assert!(matches!(
        barrier,
        Some(SessionEvent::DesktopResize {
            width: 4,
            height: 2
        })
    ));
    assert_eq!(damage, Rect::new(0, 0, 2, 2));
    assert_eq!(image.as_rgba(), [200, 0, 0, 255].repeat(4));
    assert!(matches!(
        events.try_recv(),
        Ok(SessionEvent::FramebufferUpdate { .. })
    ));
}

#[tokio::test]
async fn frame_batch_respects_the_count_limit_and_zero_wait() {
    let (sender, mut events) = mpsc::channel(2);
    for _ in 0..2 {
        sender
            .send(SessionEvent::FramebufferUpdate {
                rects: Vec::new(),
                damage: Rect::new(0, 0, 1, 1),
            })
            .await
            .unwrap();
    }
    let mut count = 0;
    extend_frame_batch(&mut events, 1, Duration::ZERO, |_, _| count += 1).await;
    assert_eq!(count, 1);
    extend_frame_batch(&mut events, 2, Duration::ZERO, |_, _| count += 1).await;
    assert_eq!(count, 2);
}

#[test]
fn rejected_desktop_password_requests_a_fresh_prompt() {
    let rejected = SessionState::Disconnected {
        reason: "The server rejected that password.".into(),
        can_retry: false,
        symbol: None,
    };
    for kind in [ProtocolKind::Vnc, ProtocolKind::Rdp] {
        assert!(reprompt_after_failure(kind, &rejected));
        assert!(!reprompt_after_failure(kind, &SessionState::Connected));
    }
    assert!(!reprompt_after_failure(ProtocolKind::Ssh, &rejected));
    let policy = SessionState::Disconnected {
        reason: "Network level authentication failed.".into(),
        can_retry: false,
        symbol: Some("nla-refused".into()),
    };
    assert!(!reprompt_after_failure(ProtocolKind::Rdp, &policy));
}

#[test]
fn rdp_domain_qualifies_only_an_unqualified_account() {
    for (name, domain, expected) in [
        ("alice", Some("CORP"), "CORP\\alice"),
        ("OTHER\\alice", Some("CORP"), "OTHER\\alice"),
        ("alice@example.test", Some("CORP"), "alice@example.test"),
        ("alice", None, "alice"),
    ] {
        assert_eq!(
            rdp_login_name(Some(name.into()), domain).as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn credential_form_closes_on_submission_and_reopens_for_a_new_request() {
    let (commands, mut driver) = mpsc::channel(1);
    let handle = SessionHandle {
        id: "sign-in-fixture".into(),
        kind: ProtocolKind::Vnc,
        commands,
        cancel: CancellationToken::new(),
    };
    let request = CredentialRequest {
        method: "Apple Remote Desktop".into(),
        kind: CredentialKind::UsernameAndPassword,
        attempt: 1,
        error: None,
        truncates_password: false,
        username_hint: Some("example".into()),
    };
    let mut prompt = CredentialPrompt::default();
    assert!(prompt.pending().is_none());
    prompt.set_request(Some(request.clone()));

    let mut password = String::from("fixture-password");
    handle.try_send(ClientCommand::Refresh).unwrap();
    assert_eq!(
        prompt.submit(&handle, Some("example".into()), &mut password),
        Err(TrySendFailed::Full),
    );
    assert_eq!(prompt.pending(), Some(&request));
    assert!(matches!(driver.try_recv().unwrap(), ClientCommand::Refresh));

    assert!(prompt
        .submit(&handle, Some("example".into()), &mut password)
        .unwrap());
    assert!(password.is_empty());
    assert!(prompt.pending().is_none());
    assert!(!prompt.submit(&handle, None, &mut password).unwrap());
    assert!(matches!(
        driver.try_recv().unwrap(),
        ClientCommand::ProvideCredentials { username: Some(user), password, save: false }
            if user == "example" && password == "fixture-password"
    ));
    assert!(matches!(
        driver.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));

    let retry = CredentialRequest {
        attempt: 2,
        error: Some("The server rejected the password.".into()),
        ..request
    };
    prompt.set_request(Some(retry.clone()));
    assert_eq!(prompt.pending(), Some(&retry));
    prompt.set_request(None);
    assert!(prompt.pending().is_none());
}

impl ProtocolDriver for TestDriver {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Vnc
    }

    fn spawn(
        &self,
        id: String,
        options: ConnectOptions,
        events: mpsc::Sender<SessionEvent>,
    ) -> Result<SessionHandle, OptionsMismatch> {
        if options.kind() != self.kind() {
            return Err(OptionsMismatch {
                expected: self.kind(),
                actual: options.kind(),
            });
        }
        let (commands, receiver) = mpsc::channel(1);
        let cancel = CancellationToken::new();
        let driver_cancel = cancel.clone();
        tokio::spawn(async move {
            let _ = events
                .send(SessionEvent::StateChanged(SessionState::Connected))
                .await;
            driver_cancel.cancelled().await;
            drop(receiver);
        });
        Ok(SessionHandle {
            id,
            kind: self.kind(),
            commands,
            cancel,
        })
    }
}

#[tokio::test]
async fn registered_driver_starts_a_session_and_owns_its_event_stream() {
    let vnc: Arc<dyn ProtocolDriver> = Arc::new(TestDriver);
    let registry = DriverRegistry::new([vnc]);
    assert!(registry.get(ProtocolKind::Rdp).is_none());
    let driver = registry.get(ProtocolKind::Vnc).unwrap();
    let (handle, mut events) = start_session(
        driver.as_ref(),
        "session-1".into(),
        ConnectOptions::vnc("example.invalid", 5900),
    )
    .unwrap();

    assert_eq!(handle.id, "session-1");
    assert_eq!(handle.kind, ProtocolKind::Vnc);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .expect("the driver should publish its connection state"),
        Some(SessionEvent::StateChanged(SessionState::Connected))
    ));
    handle.shutdown();
    assert!(tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("the event stream should close on shutdown")
        .is_none());
}

#[test]
fn startup_propagates_an_options_mismatch() {
    let error = start_session(
        &TestDriver,
        "session-2".into(),
        ConnectOptions::rdp("example.invalid", 3389),
    )
    .unwrap_err();
    assert_eq!(
        error,
        OptionsMismatch {
            expected: ProtocolKind::Vnc,
            actual: ProtocolKind::Rdp,
        }
    );
}

#[test]
fn existing_vnc_address_forms_keep_the_same_destination() {
    use remote_session::target::parse_vnc_target;
    for (input, host, port, explicit) in [
        ("office", "office", 5900, false),
        ("office:0", "office", 5900, true),
        ("office:1", "office", 5901, true),
        ("office:5901", "office", 5901, true),
        ("office::42", "office", 42, true),
        ("[fe80::1%en0]:5901", "fe80::1%en0", 5901, true),
        ("[::1]:1", "::1", 1, true),
        ("fe80::1", "fe80::1", 5900, false),
        ("VNC://bob@office:5901/", "office", 5901, true),
    ] {
        let target = parse_vnc_target(input).unwrap();
        assert_eq!(
            (target.host, target.port(), target.explicit_port.is_some()),
            (host, port, explicit)
        );
    }
}

#[test]
fn ambiguous_or_non_vnc_addresses_are_rejected() {
    use remote_session::target::parse_vnc_target;
    for input in [
        "1::2::3",
        "office 2",
        "office::0",
        "office:65536",
        "rdp://office",
        "192.168.1.1/24",
    ] {
        assert!(parse_vnc_target(input).is_err(), "{input}");
    }
}

#[test]
fn quick_connect_keeps_the_named_protocol_and_literal_port() {
    use remote_session::target::{parse_connect_target, preset_protocol};
    for (input, protocol, port) in [
        ("rdps://office:1", Some(ProtocolKind::Rdp), 1),
        ("ssh://office:22", Some(ProtocolKind::Ssh), 22),
        ("office:22", None, 5922),
        ("office::22", None, 22),
        ("office:3389", None, 3389),
    ] {
        let parsed = parse_connect_target(input, None).unwrap();
        assert_eq!(parsed.address, "office");
        assert_eq!(parsed.protocol, protocol);
        assert_eq!(parsed.port, port);
        assert!(parsed.explicit_port);
    }
    assert_eq!(preset_protocol(22), ProtocolKind::Ssh);
    assert_eq!(preset_protocol(3389), ProtocolKind::Rdp);
    assert_eq!(preset_protocol(5922), ProtocolKind::Vnc);
}

#[test]
fn quick_connect_protocol_override_preserves_only_a_typed_port() {
    use remote_session::target::parse_connect_target;
    let bare = parse_connect_target("office", None).unwrap();
    assert_eq!(bare.port_for(ProtocolKind::Rdp), 3389);
    assert_eq!(bare.port_for(ProtocolKind::Ssh), 22);
    let explicit = parse_connect_target("office::52022", None).unwrap();
    assert_eq!(explicit.port_for(ProtocolKind::Ssh), 52022);
}

#[test]
fn quick_connect_history_round_trips_usernames_ipv6_and_boundary_ids() {
    use remote_session::target::{format_target, parse_connect_target, ConnectTargetError};
    let id = "a".repeat(64);
    let boundary = format!("{id}@fe80::1%en0");
    for (protocol, address, port, username) in [
        (ProtocolKind::Vnc, "office", 42, None),
        (ProtocolKind::Ssh, "fe80::1%en0", 52022, Some("alice")),
        (
            ProtocolKind::Rdp,
            "frontdesk",
            3389,
            Some("alice@corp.example"),
        ),
        (ProtocolKind::Boundary, &boundary, 5940, None),
        (ProtocolKind::Boundary, &id, 0, None),
    ] {
        let text = format_target(protocol, address, port, username);
        let parsed = parse_connect_target(&text, None).unwrap();
        assert_eq!(
            (parsed.address.as_ref(), parsed.port, parsed.username),
            (address, port, username)
        );
    }
    assert_eq!(
        parse_connect_target("ssh://alice:fixture@office", None),
        Err(ConnectTargetError::UserInfo)
    );
}
