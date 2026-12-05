use remote_core::{DecodedRect, Rect, RectPayload};
use remote_video_render::Framebuffer;

fn red_rect(x: u16, y: u16, w: u16, h: u16) -> DecodedRect {
    let mut px = vec![0u8; w as usize * h as usize * 4];
    for p in px.as_chunks_mut::<4>().0.iter_mut() {
        p[0] = 255;
        p[3] = 255;
    }
    DecodedRect {
        rect: Rect::new(x, y, w, h),
        payload: RectPayload::Rgba(px),
    }
}

#[test]
fn apply_and_read_back() {
    let mut fb = Framebuffer::new(4, 4);
    fb.apply(&red_rect(1, 1, 2, 2)).unwrap();
    let px = |x: usize, y: usize| &fb.as_rgba()[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4];
    assert_eq!(px(1, 1), &[255, 0, 0, 255]);
    assert_eq!(px(2, 2), &[255, 0, 0, 255]);
    assert_eq!(px(0, 0), &[0, 0, 0, 255]);
    assert_eq!(px(3, 3), &[0, 0, 0, 255]);
}

#[test]
fn apply_clips_out_of_bounds() {
    let mut fb = Framebuffer::new(4, 4);
    // Rect extends past the framebuffer on both axes, must not panic.
    fb.apply(&red_rect(3, 3, 5, 5)).unwrap();
    assert_eq!(&fb.as_rgba()[(3 * 4 + 3) * 4..], &[255, 0, 0, 255]);
}

#[test]
fn copy_rect_overlapping() {
    let mut fb = Framebuffer::new(4, 1);
    // Pixels 0..4 = [A B C D]; copy [0..3] to x=1 (overlap): -> [A A B C]
    for x in 0..4 {
        fb.apply(&DecodedRect {
            rect: Rect::new(x, 0, 1, 1),
            payload: RectPayload::Rgba(vec![x as u8 + 1, 0, 0, 255]),
        })
        .unwrap();
    }
    fb.apply(&DecodedRect {
        rect: Rect::new(1, 0, 3, 1),
        payload: RectPayload::CopyRect { src_x: 0, src_y: 0 },
    })
    .unwrap();
    let reds: Vec<u8> = fb
        .as_rgba()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| p[0])
        .collect();
    assert_eq!(reds, vec![1, 1, 2, 3]);
}

/// Vertical scroll in both directions with overlapping source and
/// destination, the case the row-ordering in `copy_rect` exists for.
#[test]
fn copy_rect_overlapping_rows_both_directions() {
    // Each row is tagged with its index in the red channel.
    let build = || {
        let mut fb = Framebuffer::new(2, 6);
        for y in 0..6 {
            fb.apply(&DecodedRect {
                rect: Rect::new(0, y, 2, 1),
                payload: RectPayload::Rgba([y as u8 + 1, 0, 0, 255].repeat(2)),
            })
            .unwrap();
        }
        fb
    };
    let rows = |fb: &Framebuffer| -> Vec<u8> {
        fb.as_rgba()
            .as_chunks::<8>()
            .0
            .iter()
            .map(|r| r[0])
            .collect()
    };

    // Scroll down: rows 0..5 land at y=1 -> [1,1,2,3,4,5].
    let mut fb = build();
    fb.apply(&DecodedRect {
        rect: Rect::new(0, 1, 2, 5),
        payload: RectPayload::CopyRect { src_x: 0, src_y: 0 },
    })
    .unwrap();
    assert_eq!(rows(&fb), vec![1, 1, 2, 3, 4, 5]);

    // Scroll up: rows 1..6 land at y=0 -> [2,3,4,5,6,6].
    let mut fb = build();
    fb.apply(&DecodedRect {
        rect: Rect::new(0, 0, 2, 5),
        payload: RectPayload::CopyRect { src_x: 0, src_y: 1 },
    })
    .unwrap();
    assert_eq!(rows(&fb), vec![2, 3, 4, 5, 6, 6]);
}

#[test]
fn resize_preserves_overlap() {
    let mut fb = Framebuffer::new(2, 2);
    fb.apply(&red_rect(0, 0, 1, 1)).unwrap();
    fb.resize(3, 3);
    assert_eq!(fb.width(), 3);
    assert_eq!(&fb.as_rgba()[0..4], &[255, 0, 0, 255]);
    assert_eq!(fb.as_rgba().len(), 3 * 3 * 4);
}

#[test]
fn software_desktop_keeps_h264_contexts_independent_and_honors_both_resets() {
    use crate::h264_fixture::{blue, red};
    use remote_video_render::SoftwareDesktop;

    let mut desktop = SoftwareDesktop::new(true);
    desktop.resize(64, 18).unwrap();
    let video = |x, context_id, flags, reset, keyframe, data: &[u8]| DecodedRect {
        rect: Rect::new(x, 0, 32, 18),
        payload: RectPayload::H264 {
            data: data.to_vec(),
            flags,
            context_id,
            reset,
            keyframe,
        },
    };
    assert!(
        desktop
            .apply(&[
                video(0, 0, 0, true, true, red()),
                video(32, 1, 0, true, true, red()),
            ])
            .changed
    );
    assert!(!desktop.apply(&[video(0, 0, 1, true, false, &[])]).changed);
    assert!(
        desktop
            .apply(&[
                video(0, 0, 0, false, false, blue()),
                video(32, 1, 0, false, false, blue()),
            ])
            .changed
    );
    let pixels = desktop.framebuffer().as_rgba();
    assert!(
        pixels[0] > 200 && pixels[2] < 30,
        "left context waits for a new IDR"
    );
    assert!(
        pixels[32 * 4] < 30 && pixels[32 * 4 + 2] > 200,
        "right context still decodes"
    );

    assert!(desktop.apply(&[video(0, 0, 2, true, true, red())]).changed);
    assert!(
        desktop
            .apply(&[video(0, 0, 0, false, false, blue())])
            .changed
    );
    assert!(
        !desktop
            .apply(&[video(32, 1, 0, false, false, blue())])
            .changed
    );

    desktop.reset_connection();
    desktop.resize(64, 18).unwrap();
    assert!(
        !desktop
            .apply(&[video(0, 0, 0, false, false, blue())])
            .changed
    );
    assert_eq!(&desktop.framebuffer().as_rgba()[..4], &[0, 0, 0, 255]);
}
