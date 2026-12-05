use agent_perception::{ImageFormat, PerceptionError, Read, ReadKind, ReadRequest};
use agent_plane::limb_core::observation::Timestamp;
use agent_plane::mirror::{
    negotiation, priming_order, required_order, MirrorStatus, Mirrors, Perceive,
};
use remote_core::{ClientCommand, DecodedRect, ProtocolKind, QualityPreset, Rect, RectPayload};

fn now() -> Timestamp {
    Timestamp(1_000)
}

fn rgba(rect: Rect, colour: [u8; 4]) -> DecodedRect {
    DecodedRect {
        rect,
        payload: RectPayload::Rgba(colour.repeat(rect.width as usize * rect.height as usize)),
    }
}

fn h264(rect: Rect) -> DecodedRect {
    DecodedRect {
        rect,
        payload: RectPayload::H264 {
            // Non empty: a zero length payload is a pure control message
            // that changes no pixels and poisons nothing.
            data: vec![0, 0, 0, 1, 0x65],
            flags: 0,
            context_id: 0,
            reset: false,
            keyframe: true,
        },
    }
}

/// A mirror that has been fully painted and can answer a read.
///
/// The reader is caught up on the priming paint, which is what a real
/// attach produces too: the `Refresh` repaints the whole screen, so a rung
/// 4 read straight after it would see the whole screen as "changed".
fn primed(mirrors: &Mirrors, id: &str, size: (u16, u16)) {
    mirrors
        .attach(
            id,
            Perceive::Frames,
            ProtocolKind::Vnc,
            Some(size),
            QualityPreset::Auto,
            now(),
        )
        .expect("these test geometries are inside every budget");
    mirrors.feed(
        id,
        &[rgba(Rect::new(0, 0, size.0, size.1), [10, 20, 30, 255])],
        now(),
    );
    mirrors.take_damage(id);
}

/// The threshold, at the two sizes it has to get right.
///
/// 1920x1080 is 2,073,600 pixels. A glyph cell is about 200 of them and a
/// window is hundreds of thousands, so this is a wide gap and the test
/// walks both edges of it rather than only the happy one.
#[test]
fn a_keystrokes_echo_is_not_a_new_screen_and_a_window_is() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (1920, 1080));
    let before = mirrors.status("s1").content;

    // A glyph, a caret, a clock digit, a whole rewrapped line of text.
    // None of these is the screen becoming a different screen.
    for rect in [
        Rect::new(400, 300, 12, 20),
        Rect::new(400, 300, 2, 20),
        Rect::new(1800, 1050, 60, 20),
        Rect::new(10, 300, 1900, 20),
    ] {
        mirrors.feed("s1", &[rgba(rect, [1, 2, 3, 255])], now());
    }
    assert_eq!(
        mirrors.status("s1").content,
        before,
        "an agent that fences itself out with its own echo is a fence nobody keeps"
    );

    // A file dialog. Notepad. Anything that can take focus and eat the
    // next keystroke.
    mirrors.feed(
        "s1",
        &[rgba(Rect::new(0, 0, 900, 600), [4, 5, 6, 255])],
        now(),
    );
    assert_eq!(
        mirrors.status("s1").content,
        before.next(),
        "a window sized repaint is the whole reason this counter exists"
    );
}

/// The Raspberry Pi incident, through the same seam the event pump uses.
///
/// wayvnc at 1280x720 resent the whole screen while a terminal caret
/// blinked, and with the fence measuring rectangle area the content
/// generation went from 28 to 37 in a few seconds of a still screen, so an
/// agent that had just looked was refused typing. What it measures now is
/// what changed, so a resend moves nothing and a real window still does.
#[test]
fn a_server_that_resends_the_whole_screen_unchanged_does_not_fence_typing() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (1280, 720));
    let whole = Rect::new(0, 0, 1280, 720);
    let before = mirrors.status("s1").content;

    let mut caret_on = [10u8, 20, 30, 255].repeat(1280 * 720);
    for y in 400..418 {
        for x in 300..309 {
            caret_on[(y * 1280 + x) * 4..(y * 1280 + x) * 4 + 4]
                .copy_from_slice(&[220, 220, 220, 255]);
        }
    }
    for _ in 0..10 {
        mirrors.feed("s1", &[rgba(whole, [10, 20, 30, 255])], now());
        mirrors.feed(
            "s1",
            &[DecodedRect {
                rect: whole,
                payload: RectPayload::Rgba(caret_on.clone()),
            }],
            now(),
        );
    }
    assert_eq!(
        mirrors.status("s1").content,
        before,
        "twenty whole screen resends that only blinked a caret must not count as new screens"
    );
    assert!(mirrors.admit_typing("s1", Some(before)).is_ok());

    // And the other edge: something window sized that really is new.
    mirrors.feed(
        "s1",
        &[rgba(Rect::new(200, 100, 700, 450), [200, 200, 200, 255])],
        now(),
    );
    assert_eq!(mirrors.status("s1").content, before.next());
}

/// A repaint that arrives as many rectangles counts as what it covers, not
/// as its largest piece.
///
/// A server is free to send one window as a grid of tiles, and a rule that
/// looked at rectangles one at a time would miss every one of them.
#[test]
fn a_window_that_arrives_as_tiles_still_counts_as_a_window() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (1920, 1080));
    let before = mirrors.status("s1").content;

    let tiles: Vec<DecodedRect> = (0..16)
        .map(|i| rgba(Rect::new((i % 4) * 200, (i / 4) * 200, 200, 200), [7; 4]))
        .collect();
    mirrors.feed("s1", &tiles, now());
    assert_eq!(mirrors.status("s1").content, before.next());
}

/// A resize is a new screen for typing as well as for clicking.
///
/// Both counters move, and they are separate counters: nothing here reads
/// one off the other.
#[test]
fn a_resize_moves_both_generations() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (1280, 720));
    let before = mirrors.status("s1");
    mirrors.resize("s1", 1920, 1080);
    let after = mirrors.status("s1");
    assert_eq!(after.generation, before.generation.next());
    assert_eq!(after.content, before.content.next());
}

/// The one place the comparison is written, reached through the plane.
///
/// An attachment that has looked at the current screen may type; one that
/// looked at an older one may not; one that has never looked may not, and
/// that last arm is the incident.
#[test]
fn typing_is_admitted_only_against_the_screen_that_was_read() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (1920, 1080));
    let seen = mirrors.status("s1").content;

    assert!(mirrors.admit_typing("s1", Some(seen)).is_ok());
    assert!(mirrors.admit_typing("s1", None).is_err());

    mirrors.feed(
        "s1",
        &[rgba(Rect::new(0, 0, 900, 600), [4, 5, 6, 255])],
        now(),
    );
    let rejected = mirrors
        .admit_typing("s1", Some(seen))
        .expect_err("a window opened over what was read");
    // Both numbers in the sentence, the way the geometry refusal carries
    // both of its own.
    let why = rejected.to_string();
    assert!(why.contains(&seen.to_string()), "{why}");
    assert!(why.contains(&seen.next().to_string()), "{why}");

    // A session nothing is subscribed to has no fence of its own and is
    // judged against a fresh one, so an attachment that asked to perceive
    // nothing is refused rather than waved through.
    assert!(mirrors.admit_typing("nothing-here", None).is_err());
}

/// The default preset on a capable server is the case, and it is the one
/// that has to produce a sequence rather than a shrug.
#[test]
fn the_default_preset_on_a_capable_server_has_to_renegotiate() {
    let steps = negotiation(true, true).expect("Auto and Medium both allow H.264");
    assert!(
        matches!(steps[0], ClientCommand::SetQuality(QualityPreset::High)),
        "the flag is cleared first, and High is the only preset that clears it without costing colour"
    );
    assert!(
        matches!(steps[1], ClientCommand::Refresh),
        "the refresh comes second: without it every region a live decoder context owned stays black"
    );
}

#[test]
fn a_session_that_never_offered_h264_is_left_alone() {
    assert!(negotiation(true, false).is_none());
    assert!(negotiation(false, true).is_none());
    assert!(negotiation(false, false).is_none());
}

/// The order travels with the refusal, so it cannot be lost between this
/// file and whoever reads a refusal.
#[test]
fn the_order_a_negotiation_would_take_is_nameable() {
    let order = required_order();
    assert_eq!(order.len(), 2);
    assert!(order[0].contains("allow_h264"), "{}", order[0]);
    assert!(order[1].starts_with("refresh"), "{}", order[1]);
}

/// Only VNC pays for the preset change, and every protocol pays for the
/// refresh, because a mirror that is never refreshed is opaque black.
#[test]
fn only_vnc_gets_the_preset_change_and_everything_gets_the_refresh() {
    let vnc = priming_order(ProtocolKind::Vnc);
    assert_eq!(vnc.len(), 2);
    assert!(matches!(
        vnc[0],
        ClientCommand::SetQuality(QualityPreset::High)
    ));
    assert!(matches!(vnc[1], ClientCommand::Refresh));

    let rdp = priming_order(ProtocolKind::Rdp);
    assert_eq!(rdp.len(), 1, "no RDP encoder in this build emits H.264");
    assert!(matches!(rdp[0], ClientCommand::Refresh));
}

/// `03 §9 A3`. A mirror allocated against a session that has been
/// connected for ten minutes is opaque black, and the black is refused
/// rather than handed back as a screenshot.
#[test]
fn a_mirror_that_has_not_been_painted_refuses_rather_than_serving_black() {
    let mirrors = Mirrors::default();
    let attached = mirrors
        .attach(
            "s1",
            Perceive::Frames,
            ProtocolKind::Vnc,
            Some((64, 64)),
            QualityPreset::Auto,
            now(),
        )
        .expect("attached");
    assert_eq!(attached.negotiate.len(), 2, "the 03 §3.4 order goes out");
    let status = mirrors.status("s1");
    assert!(status.mirror);
    assert!(!status.primed, "nothing has been painted yet");

    let refused = mirrors
        .read("s1", &ReadRequest::frame(), now())
        .expect_err("the black is not a screenshot");
    assert_eq!(refused.as_str(), "PRIMING");
    assert!(
        refused.is_transient(),
        "priming resolves on its own once the refresh lands, and an agent has to be able to tell that from a dead end"
    );
}

/// **The test this whole module exists for.**
///
/// An H.264 rectangle reaches an attached mirror. The pixels underneath it
/// are whatever was there before, so the read must refuse or say the
/// region is stale, and must never hand back a clean frame.
#[test]
fn an_h264_rect_is_refused_or_reported_stale_and_never_returned_clean() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (64, 64));
    // …the picture is trustworthy at this point.
    let clean = mirrors
        .read("s1", &ReadRequest::frame(), now())
        .expect("a fully painted mirror answers");
    match clean {
        Read::Frame(observation) => assert!(
            observation.coverage.is_complete(),
            "nothing has poisoned it yet"
        ),
        other => panic!("expected a frame, got {other:?}"),
    }

    // …and then a video rectangle arrives, which the mirror cannot
    // composite because the decoder is in the webview.
    mirrors.feed("s1", &[h264(Rect::new(16, 16, 32, 32))], now());

    let refused = mirrors
        .read("s1", &ReadRequest::frame(), now())
        .expect_err("00 R6: the moving region is stale and the read must say so");
    assert_eq!(refused.as_str(), "STALE_REGION");
    assert!(
        !refused.is_transient(),
        "staleness resolves only when the session stops advertising H.264, which is the plane's job and not the agent's"
    );

    // The only other permitted answer is a frame that NAMES the stale
    // rectangles. There is no third answer where the pixels come back
    // clean.
    let annotated = mirrors
        .read("s1", &ReadRequest::frame().annotating_stale(), now())
        .expect("annotating is the other half of 00 R6");
    match annotated {
        Read::Frame(observation) => assert!(
            !observation.coverage.is_complete(),
            "an annotated frame over a poisoned region must not claim complete coverage"
        ),
        other => panic!("expected a frame, got {other:?}"),
    }

    let status = mirrors.status("s1");
    assert_eq!(
        status.h264_rects, 1,
        "the count is what says a renegotiation did not take"
    );
}

/// A zero length H.264 payload is a pure control message: it changes no
/// pixels, so it must not poison a region either. Getting this wrong would
/// make every session that resets a decoder context unreadable forever.
#[test]
fn an_empty_h264_control_message_poisons_nothing() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (64, 64));
    mirrors.feed(
        "s1",
        &[DecodedRect {
            rect: Rect::new(0, 0, 64, 64),
            payload: RectPayload::H264 {
                data: Vec::new(),
                flags: 1,
                context_id: 0,
                reset: true,
                keyframe: false,
            },
        }],
        now(),
    );
    assert!(mirrors.read("s1", &ReadRequest::frame(), now()).is_ok());
}

/// `03 §9 A5`. A client that only watches for change has nothing
/// allocated on its behalf, and it still gets its rectangles.
#[test]
fn watching_for_change_allocates_no_framebuffer() {
    let mirrors = Mirrors::default();
    mirrors
        .attach(
            "s1",
            Perceive::Damage,
            ProtocolKind::Vnc,
            Some((3840, 2160)),
            QualityPreset::Auto,
            now(),
        )
        .expect("a damage subscription is admitted whatever the size");
    assert_eq!(mirrors.bytes_in_use(), 0, "not one byte of framebuffer");

    mirrors.feed(
        "s1",
        &[rgba(Rect::new(4, 8, 16, 16), [1, 2, 3, 255])],
        now(),
    );
    let (delta, _, _) = mirrors.take_damage("s1").expect("subscribed");
    assert_eq!(delta.rects, vec![Rect::new(4, 8, 16, 16)]);

    // …and no pixels, because none were paid for.
    assert!(matches!(
        mirrors.read("s1", &ReadRequest::frame(), now()),
        Err(PerceptionError::NoMirror)
    ));
}

/// `00 R5`. Over the budget it refuses and names the number. It does not
/// allocate something smaller, and there is no variant of the answer that
/// could.
#[test]
fn a_framebuffer_over_the_pixel_budget_is_refused_rather_than_shrunk() {
    let mirrors = Mirrors::default();
    let refused = mirrors
        .attach(
            "s1",
            Perceive::Frames,
            ProtocolKind::Vnc,
            Some((10000, 10000)),
            QualityPreset::Auto,
            now(),
        )
        .expect_err("100 megapixels is over every budget");
    assert_eq!(refused.tag, "BUDGET_REFUSED");
    assert!(
        refused.why.contains("no smaller image was substituted"),
        "{}",
        refused.why
    );
    assert_eq!(mirrors.bytes_in_use(), 0);
}

/// A session that has not said how big it is cannot be mirrored, and the
/// refusal says which kind of session will never say.
#[test]
fn a_session_with_no_geometry_is_refused_by_name() {
    let mirrors = Mirrors::default();
    let refused = mirrors
        .attach(
            "s1",
            Perceive::Frames,
            ProtocolKind::Ssh,
            None,
            QualityPreset::Auto,
            now(),
        )
        .expect_err("a PTY has no framebuffer");
    assert_eq!(refused.tag, "NO_FRAMEBUFFER");
    assert!(refused.why.contains("terminal.read"), "{}", refused.why);
}

/// The person gets their session back. The preset handed to `attach` is
/// the one `detach` returns, and detaching twice does not ask for a second
/// preset change.
#[test]
fn detaching_hands_back_the_preset_to_restore_exactly_once() {
    let mirrors = Mirrors::default();
    mirrors
        .attach(
            "s1",
            Perceive::Frames,
            ProtocolKind::Vnc,
            Some((64, 64)),
            QualityPreset::Medium,
            now(),
        )
        .expect("attached");
    assert_eq!(mirrors.detach("s1"), Some(QualityPreset::Medium));
    assert_eq!(
        mirrors.detach("s1"),
        None,
        "a cleanup path has to be safe to call twice, and a second SetQuality would be a second repaint for nothing"
    );
    assert_eq!(mirrors.bytes_in_use(), 0);
}

/// A damage only subscriber never changed the preset, so it owes the
/// person nothing on the way out.
#[test]
fn watching_for_change_costs_the_person_no_preset_change() {
    let mirrors = Mirrors::default();
    let attached = mirrors
        .attach(
            "s1",
            Perceive::Damage,
            ProtocolKind::Vnc,
            Some((64, 64)),
            QualityPreset::Auto,
            now(),
        )
        .expect("attached");
    assert!(attached.negotiate.is_empty());
    assert_eq!(mirrors.detach("s1"), None);
}

/// `00 R5`'s idle half: a mirror nobody has read for the timeout is freed,
/// and freeing it does not lose the damage cursor.
#[test]
fn an_idle_mirror_is_freed_and_the_damage_subscription_survives() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (64, 64));
    assert!(mirrors.bytes_in_use() > 0);

    let freed = mirrors.reap(Timestamp(now().0 + 60_001));
    assert_eq!(freed, 64 * 64 * 4);
    assert_eq!(mirrors.bytes_in_use(), 0);

    mirrors.feed("s1", &[rgba(Rect::new(0, 0, 8, 8), [4, 5, 6, 255])], now());
    let (delta, _, _) = mirrors.take_damage("s1").expect("still subscribed");
    assert_eq!(delta.rects, vec![Rect::new(0, 0, 8, 8)]);
}

/// A mirror the reaper freed is allocated again black on the next attach,
/// and that attach has to send the refresh that paints it. It used to send
/// nothing because the session still had a preset recorded, and a still
/// desktop then refused every read with PRIMING for good.
#[test]
fn a_mirror_attached_again_after_the_reaper_freed_it_is_primed_again() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (64, 64));
    mirrors.reap(Timestamp(now().0 + 60_001));
    assert_eq!(mirrors.bytes_in_use(), 0);

    let again = mirrors
        .attach(
            "s1",
            Perceive::Frames,
            ProtocolKind::Vnc,
            Some((64, 64)),
            QualityPreset::Low,
            now(),
        )
        .expect("attached");
    assert_eq!(
        again.negotiate.len(),
        2,
        "fresh black pixels need the 03 §3.4 order, refresh included"
    );
    assert_eq!(
        mirrors.detach("s1"),
        Some(QualityPreset::Auto),
        "the person's preset is the one from the FIRST attach, never the one a renegotiated session reports"
    );
}

/// A second attach on a mirror that is still allocated sends nothing.
#[test]
fn a_second_attach_on_a_live_mirror_sends_no_second_refresh() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (64, 64));
    let again = mirrors
        .attach(
            "s1",
            Perceive::Frames,
            ProtocolKind::Vnc,
            Some((64, 64)),
            QualityPreset::Auto,
            now(),
        )
        .expect("attached");
    assert!(again.negotiate.is_empty());
}

/// `00 R10`. A read fenced against a generation the session has moved past
/// is refused: the caller is asking about a screen that no longer exists.
#[test]
fn a_read_fenced_against_a_screen_that_has_gone_is_refused() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (64, 64));
    let first = mirrors.status("s1").generation;

    mirrors.resize("s1", 128, 128);
    assert_ne!(mirrors.status("s1").generation, first);

    let refused = mirrors
        .read("s1", &ReadRequest::frame().fenced_at(first), now())
        .expect_err("that screen is gone");
    assert_eq!(refused.as_str(), "GEOMETRY_CHANGED");
}

/// Rung 4 crops around what changed, and it does it from the rect LIST.
/// `Rect::union` is a bounding box, so two changes in opposite corners
/// union to the whole screen (`00 R39b`).
#[test]
fn the_default_read_is_a_crop_around_what_changed() {
    // 512 square rather than 64, because rung 4 falls back to a
    // downscaled full frame when the crop would cover more than a quarter
    // of the screen (`03 §9 A10`), and an 8x8 change plus a 64 pixel
    // margin is more than a quarter of a 64 square desktop.
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (512, 512));
    let reader = mirrors.reader("s1").expect("subscribed");

    mirrors.feed(
        "s1",
        &[rgba(Rect::new(100, 100, 8, 8), [200, 0, 0, 255])],
        now(),
    );

    let read = mirrors
        .read("s1", &ReadRequest::change(reader), now())
        .expect("a crop around the change");
    match read {
        Read::Frame(observation) => {
            assert_eq!(observation.rung.as_str(), "change");
            assert_eq!(
                observation.damage,
                vec![Rect::new(100, 100, 8, 8)],
                "the LIST travels, not a union"
            );
            assert!(
                observation.image.space.region.width < 512,
                "a crop, not the whole screen: {:?}",
                observation.image.space.region
            );
            assert!(observation.image.space.is_unscaled(), "rung 4 is scale 1.0");
            assert_eq!(observation.image.format, ImageFormat::Png);
        }
        other => panic!("expected a frame, got {other:?}"),
    }
}

/// Rung 4 with nothing to show is an ANSWER and not an error. An agent
/// that receives an error for "nothing changed" retries immediately rather
/// than waiting, which turns the cheapest rung into a spin loop.
#[test]
fn nothing_changed_is_an_answer() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (64, 64));
    let reader = mirrors.reader("s1").expect("subscribed");

    let read = mirrors
        .read("s1", &ReadRequest::change(reader), now())
        .expect("unchanged is not a failure");
    assert!(matches!(read, Read::Unchanged { .. }));
}

/// A region outside the framebuffer is refused and never clamped: a
/// clamped region is a picture of somewhere else.
#[test]
fn a_region_off_the_screen_is_refused_rather_than_clamped() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (64, 64));
    let refused = mirrors
        .read("s1", &ReadRequest::region(Rect::new(40, 40, 64, 64)), now())
        .expect_err("half of that rectangle is off the screen");
    assert_eq!(refused.as_str(), "OUT_OF_BOUNDS");
}

/// A session nobody asked to perceive is not in the map, so feeding it is
/// a hash lookup and nothing else (`03 §9 A5`).
#[test]
fn a_session_nobody_perceives_costs_a_lookup() {
    let mirrors = Mirrors::default();
    mirrors.feed(
        "never-attached",
        &[rgba(Rect::new(0, 0, 8, 8), [0; 4])],
        now(),
    );
    assert_eq!(mirrors.bytes_in_use(), 0);
    assert_eq!(mirrors.status("never-attached"), MirrorStatus::default());
}

#[test]
fn perceive_parses_the_boolean_and_the_three_words() {
    use serde_json::json;
    assert_eq!(Perceive::parse(None), Perceive::None);
    assert_eq!(Perceive::parse(Some(&json!(false))), Perceive::None);
    assert_eq!(Perceive::parse(Some(&json!(true))), Perceive::Frames);
    assert_eq!(Perceive::parse(Some(&json!("frames"))), Perceive::Frames);
    assert_eq!(Perceive::parse(Some(&json!("damage"))), Perceive::Damage);
    assert_eq!(
        Perceive::parse(Some(&json!("everything"))),
        Perceive::None,
        "a surface that drives other people's machines lands a malformed setting on the quietest value"
    );
}

/// The read kinds a caller can ask for all reach the mirror, and each one
/// reports which rung answered it.
#[test]
fn every_rung_reports_which_rung_answered_it() {
    let mirrors = Mirrors::default();
    primed(&mirrors, "s1", (512, 512));
    let reader = mirrors.reader("s1").expect("subscribed");
    mirrors.feed("s1", &[rgba(Rect::new(8, 8, 4, 4), [7, 7, 7, 255])], now());
    for (request, rung) in [
        (ReadRequest::frame(), "frame"),
        (ReadRequest::region(Rect::new(0, 0, 16, 16)), "region"),
        (
            ReadRequest {
                kind: ReadKind::Change { reader, margin: 0 },
                ..ReadRequest::change(reader)
            },
            "change",
        ),
    ] {
        match mirrors.read("s1", &request, now()).expect("answered") {
            Read::Frame(observation) => assert_eq!(observation.rung.as_str(), rung),
            Read::Unchanged { .. } => panic!("{rung} had something to show"),
        }
    }
}
