use remote_core::{
    driver::TrySendFailed, events::ScreenInfo, ClientCommand, ProtocolKind, SessionHandle,
};
use remote_input::{Button, FrameFit, Input, Shortcut, SignInControl, Viewport};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn channel(capacity: usize) -> (Input, mpsc::Receiver<ClientCommand>, CancellationToken) {
    let (commands, receiver) = mpsc::channel(capacity);
    let cancel = CancellationToken::new();
    let input = Input::new(SessionHandle {
        id: "fixture".into(),
        kind: ProtocolKind::Vnc,
        commands,
        cancel: cancel.clone(),
    });
    (input, receiver, cancel)
}

#[test]
fn sign_in_tab_reaches_remember_and_navigation_wraps() {
    use SignInControl::{Cancel, Connect, Password, Remember, Username};

    let order = [Username, Password, Remember, Cancel, Connect];
    for (index, control) in order.into_iter().enumerate() {
        assert_eq!(
            SignInControl::tab(Some(control), false, true, false, true),
            order[(index + 1) % order.len()],
        );
        assert_eq!(
            SignInControl::tab(Some(control), true, true, false, true),
            order[(index + order.len() - 1) % order.len()],
        );
    }

    assert_eq!(
        SignInControl::tab(None, false, false, false, false),
        Password
    );
    assert_eq!(
        SignInControl::tab(Some(Password), false, false, false, false),
        Remember
    );
    assert_eq!(
        SignInControl::tab(Some(Cancel), false, false, false, false),
        Password
    );
    assert_eq!(
        SignInControl::tab(Some(Password), true, false, false, false),
        Cancel
    );
    assert_eq!(
        SignInControl::tab(Some(Username), false, true, true, true),
        SignInControl::Domain
    );
    assert_eq!(
        SignInControl::tab(Some(Password), true, true, true, true),
        SignInControl::Domain
    );
}

#[test]
fn aspect_fit_accepts_only_frame_pixels() {
    let viewport = Viewport::contain((10., 20.), (1000., 1000.), (200, 100)).unwrap();
    assert_eq!(viewport.project((10., 269.)), None);
    assert_eq!(viewport.project((10., 270.)), Some((0, 0)));
    assert_eq!(viewport.project((1009.5, 769.5)), Some((199, 99)));
    assert_eq!(viewport.project((1010., 400.)), None);
    assert_eq!(viewport.project((500., 770.)), None);
    assert_eq!(viewport.project((f32::NAN, 400.)), None);
    assert!(Viewport::contain((0., 0.), (300., 200.), (0, 100)).is_none());
}

#[test]
fn selected_monitor_paints_and_sends_input_in_the_same_desktop_coordinates() {
    let screen = ScreenInfo {
        id: 2,
        x: 1920,
        y: 120,
        width: 1280,
        height: 720,
        flags: 0,
        primary: false,
    };
    let place = |screen| {
        Viewport::place_region(
            (10., 10.),
            (640., 480.),
            (3200, 1080),
            Some(screen),
            FrameFit::AspectFit,
            1.,
        )
    };
    let viewport = place(screen).unwrap();
    assert_eq!(viewport.bounds(), ((10., 70.), (640., 360.)));
    assert_eq!(viewport.frame_bounds(), ((-950., 10.), (1600., 540.)));
    assert_eq!(viewport.project((10., 70.)), Some((1920, 120)));
    assert_eq!(viewport.project((649.5, 429.5)), Some((3199, 839)));
    assert_eq!(viewport.project((650., 430.)), None);
    assert!(place(ScreenInfo { x: 1921, ..screen }).is_none());
    let zoomed = viewport.zoom(2.);
    assert_eq!(zoomed.project((330., 250.)), Some((2560, 480)));
    assert_eq!(zoomed.project((10., 70.)), Some((2240, 300)));
}

#[test]
fn key_up_uses_the_keysym_sent_on_press() {
    let (mut input, mut commands, _) = channel(8);
    input.enable().unwrap();
    input.key("a", Some('A'), true).unwrap();
    input.key("a", Some('a'), false).unwrap();
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::SetViewOnly(false)
    ));
    for expected in [true, false] {
        assert!(matches!(commands.try_recv().unwrap(),
            ClientCommand::Key { keysym: 0x41, keycode: None, down } if down == expected
        ));
    }
}

#[test]
fn another_view_inherits_the_keyboard_mode_without_held_input() {
    let (mut original, mut commands, _) = channel(8);
    original.set_physical_keys(true);
    original.enable().unwrap();
    original.key("a", Some('a'), true).unwrap();
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::SetViewOnly(false)
    ));
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::Key {
            keycode: Some(0x1e),
            down: true,
            ..
        }
    ));

    let mut other = original.new_view();
    assert!(!other.active());
    other.enable().unwrap();
    other.key("a", Some('a'), false).unwrap();
    other.key("a", Some('a'), true).unwrap();
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::SetViewOnly(false)
    ));
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::Key {
            keycode: Some(0x1e),
            down: true,
            ..
        }
    ));
    assert!(commands.try_recv().is_err());
}

#[test]
fn input_can_resume_after_focus_loss_without_replaying_held_keys() {
    let (mut input, mut commands, cancel) = channel(8);
    input.enable().unwrap();
    input.key("a", Some('a'), true).unwrap();
    input.release().unwrap();
    assert!(!input.active());
    input.key("a", Some('a'), false).unwrap();

    input.enable().unwrap();
    input.key("a", Some('a'), false).unwrap();
    input.key("b", Some('b'), true).unwrap();
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::SetViewOnly(false)
    ));
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::Key {
            keysym: 0x61,
            down: true,
            ..
        }
    ));
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::ReleaseAllKeys
    ));
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::SetViewOnly(true)
    ));
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::SetViewOnly(false)
    ));
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::Key {
            keysym: 0x62,
            down: true,
            ..
        }
    ));
    assert!(matches!(
        commands.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    assert!(!cancel.is_cancelled());
}

#[test]
fn shortcut_is_queued_as_ordered_pairs_or_left_unsent() {
    let (mut input, mut commands, cancel) = channel(6);
    input.enable().unwrap();
    assert!(matches!(
        input.shortcut(Shortcut::ControlAltDelete),
        Err(TrySendFailed::Full)
    ));
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::SetViewOnly(false)
    ));
    assert!(commands.try_recv().is_err());
    assert!(!cancel.is_cancelled());

    input.shortcut(Shortcut::ControlAltDelete).unwrap();
    let transitions = std::iter::from_fn(|| commands.try_recv().ok())
        .map(|command| {
            let ClientCommand::Key { keysym, down, .. } = command else {
                panic!("expected key transition");
            };
            (keysym, down)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        transitions,
        [
            (0xffe3, true),
            (0xffe9, true),
            (0xffff, true),
            (0xffff, false),
            (0xffe9, false),
            (0xffe3, false),
        ]
    );
}

#[test]
fn dragging_outside_the_frame_releases_at_the_last_remote_point() {
    let (mut input, mut commands, _) = channel(8);
    input.enable().unwrap();
    input.button(Button::Left, true, None).unwrap(); // letterbox press
    input.button(Button::Left, true, Some((50, 90))).unwrap();
    input.button(Button::Left, false, None).unwrap();
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::SetViewOnly(false)
    ));
    for expected in [1, 0] {
        assert!(matches!(commands.try_recv().unwrap(),
            ClientCommand::Pointer { x: 50, y: 90, button_mask } if button_mask == expected
        ));
    }
    assert!(commands.try_recv().is_err());
}

#[test]
fn motion_backpressure_is_lossy_but_a_lost_button_release_closes_the_session() {
    let (mut input, mut commands, cancel) = channel(1);
    input.enable().unwrap();
    input.move_pointer((12, 21)).unwrap();
    assert!(!cancel.is_cancelled());
    commands.try_recv().unwrap(); // enable left the queue
    input.button(Button::Left, true, Some((12, 21))).unwrap();
    assert!(matches!(
        input.button(Button::Left, false, None),
        Err(TrySendFailed::Full)
    ));
    assert!(cancel.is_cancelled());
    assert!(!input.active());
}

#[test]
fn scaled_wheel_lines_produce_one_remote_notch() {
    let (mut input, mut commands, _) = channel(8);
    input.enable().unwrap();
    commands.try_recv().unwrap();
    for _ in 0..2 {
        input
            .wheel((10, 20), 0., remote_input::wheel_notches(1.5, 3))
            .unwrap();
    }
    for expected in [8, 0] {
        assert!(matches!(commands.try_recv().unwrap(),
            ClientCommand::Pointer { button_mask, .. } if button_mask == expected));
    }
    assert!(commands.try_recv().is_err());
    assert_eq!(remote_input::wheel_notches(u32::MAX as f32, u32::MAX), 1.);
    assert_eq!(remote_input::wheel_notches(0., 0), 0.);
}

#[test]
fn dropping_unsent_presses_keeps_the_session_and_suppresses_an_unmatched_release() {
    let (mut input, mut commands, cancel) = channel(1);
    input.enable().unwrap();
    input.key("a", Some('a'), true).unwrap();
    input.wheel((10, 20), 0., 1.).unwrap();
    assert!(input.active());
    assert!(!cancel.is_cancelled());
    commands.try_recv().unwrap();
    input.key("a", Some('a'), false).unwrap();
    assert!(commands.try_recv().is_err());
}

#[test]
fn wheel_pulse_requires_space_for_both_messages() {
    let (mut input, mut commands, cancel) = channel(2);
    input.enable().unwrap();
    input.wheel((10, 20), 0., 1.).unwrap();
    assert!(input.active());
    assert!(!cancel.is_cancelled());
    commands.try_recv().unwrap();
    assert!(commands.try_recv().is_err());
    input.wheel((10, 20), 0., 1.).unwrap();
    for mask in [8, 0] {
        assert!(matches!(commands.try_recv().unwrap(),
            ClientCommand::Pointer { button_mask, .. } if button_mask == mask));
    }
}

#[test]
fn pressed_modifiers_track_only_delivered_transitions() {
    use remote_input::Modifiers;
    let (mut input, mut commands, cancel) = channel(1);
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    input.enable().unwrap();
    assert!(!input.modifiers(shift).unwrap());
    assert!(!cancel.is_cancelled());
    commands.try_recv().unwrap();
    assert!(input.modifiers(Modifiers::default()).unwrap());
    assert!(commands.try_recv().is_err());
    assert!(input.modifiers(shift).unwrap());
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::Key {
            keysym: 0xffe1,
            down: true,
            ..
        }
    ));
    assert!(input.modifiers(Modifiers::default()).unwrap());
    assert!(matches!(
        commands.try_recv().unwrap(),
        ClientCommand::Key {
            keysym: 0xffe1,
            down: false,
            ..
        }
    ));
}

#[test]
fn actual_size_and_stretched_images_project_using_the_rendered_rectangle() {
    use remote_input::FrameFit;
    let actual = Viewport::place(
        (10., 20.),
        (1000., 500.),
        (800, 600),
        FrameFit::ActualSize,
        2.,
    )
    .unwrap();
    assert_eq!(actual.bounds(), ((310., 120.), (400., 300.)));
    assert_eq!(actual.project((510., 270.)), Some((400, 300)));
    let stretch =
        Viewport::place((10., 20.), (1000., 500.), (800, 600), FrameFit::Fill, 1.).unwrap();
    assert_eq!(stretch.bounds(), ((10., 20.), (1000., 500.)));
    assert_eq!(stretch.project((510., 270.)), Some((400, 300)));
}

#[test]
fn rdp_routes_named_keys_and_chords_as_scancodes_but_plain_text_as_unicode() {
    use remote_input::Modifiers;
    let (sender, mut commands) = mpsc::channel(16);
    let mut input = Input::new(SessionHandle {
        id: "rdp-input".into(),
        kind: ProtocolKind::Rdp,
        commands: sender,
        cancel: CancellationToken::new(),
    });
    input.enable().unwrap();
    commands.try_recv().unwrap();
    input.key("ArrowRight", None, true).unwrap();
    input.key("ArrowRight", None, false).unwrap();
    input
        .modifiers(Modifiers {
            control: true,
            ..Modifiers::default()
        })
        .unwrap();
    input.key("a", Some('a'), true).unwrap();
    input.key("a", Some('a'), false).unwrap();
    input.modifiers(Modifiers::default()).unwrap();
    input.key("a", Some('a'), true).unwrap();
    for (expected, pressed) in [
        (Some(0xcd), true),
        (Some(0xcd), false),
        (Some(0x1d), true),
        (Some(0x1e), true),
        (Some(0x1e), false),
        (Some(0x1d), false),
        (None, true),
    ] {
        assert!(
            matches!(commands.try_recv().unwrap(), ClientCommand::Key { keycode, down, .. } if keycode == expected && down == pressed)
        );
    }
}
#[test]
fn native_size_pan_keeps_every_edge_addressable() {
    use remote_input::{FrameFit, Viewport};
    let viewport =
        Viewport::place((0., 0.), (100., 100.), (200, 150), FrameFit::ActualSize, 1.).unwrap();
    assert_eq!(
        viewport
            .pan_to((0., 0.), (100., 100.), (0., 0.))
            .project((0., 0.)),
        Some((0, 0))
    );
    assert_eq!(
        viewport
            .pan_to((0., 0.), (100., 100.), (100., 100.))
            .project((99., 99.)),
        Some((199, 149))
    );
}

#[test]
fn mixed_density_layout_projects_each_visible_region_to_backing_pixels() {
    use remote_core::{AppleDisplayInfo, Rect};
    use remote_input::{FrameFit, Viewport};
    let displays = [
        AppleDisplayInfo {
            id: 1,
            backing: Rect::new(0, 0, 100, 100),
            points: Rect::new(0, 0, 100, 100),
            density: 1.,
            primary: true,
        },
        AppleDisplayInfo {
            id: 2,
            backing: Rect::new(100, 0, 200, 200),
            points: Rect::new(100, 0, 100, 100),
            density: 2.,
            primary: false,
        },
    ];
    let views = Viewport::mixed_density(
        (0., 0.),
        (200., 100.),
        (300, 200),
        &displays,
        FrameFit::AspectFit,
        1.,
        None,
    )
    .unwrap();
    assert_eq!(views[0].project((50., 50.)), Some((50, 50)));
    assert_eq!(views[1].project((150., 50.)), Some((200, 100)));
    assert_eq!(views[0].project((150., 50.)), None);
    let retina = displays[1];
    let separate = Viewport::place_display(
        (0., 0.),
        (100., 100.),
        (300, 200),
        retina,
        FrameFit::AspectFit,
        2.,
    )
    .unwrap();
    let selected =
        Viewport::place((0., 0.), (100., 100.), (200, 200), FrameFit::AspectFit, 2.).unwrap();
    for (x, y) in [(0., 0.), (34.5, 70.), (99.5, 99.5)] {
        let combined = views[1].project((100. + x, y)).unwrap();
        assert_eq!(separate.project((x, y)), Some(combined));
        assert_eq!(
            selected.project((x, y)),
            Some((combined.0 - retina.backing.x, combined.1))
        );
    }
}
