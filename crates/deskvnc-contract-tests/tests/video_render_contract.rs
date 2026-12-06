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
fn bgra_snapshot_copies_full_width_or_cropped_rows() {
    let mut framebuffer = Framebuffer::new(3, 3);
    let pixels: Vec<_> = (0..9).flat_map(|i| [i, 42, 100 + i, 255]).collect();
    framebuffer
        .apply(&DecodedRect {
            rect: Rect::new(0, 0, 3, 3),
            payload: RectPayload::Rgba(pixels),
        })
        .unwrap();
    let bgra = |indices: &[u8]| {
        indices
            .iter()
            .flat_map(|&i| [100 + i, 42, i, 255])
            .collect::<Vec<_>>()
    };
    assert_eq!(
        framebuffer.copy_bgra(Rect::new(0, 1, 3, 2)).unwrap(),
        bgra(&[3, 4, 5, 6, 7, 8])
    );
    assert_eq!(
        framebuffer.copy_bgra(Rect::new(1, 0, 1, 3)).unwrap(),
        bgra(&[1, 4, 7])
    );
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
#[test]
fn software_desktop_tiles_wide_frames_without_losing_cross_tile_pixels() {
    use remote_core::{DecodedRect, Rect, RectPayload};
    use remote_video_render::SoftwareDesktop;

    let mut desktop = SoftwareDesktop::new(true);
    for (width, height) in [(5120, 1440), (5120, 2880), (6016, 3384), (7680, 2160)] {
        desktop.resize(width, height).unwrap();
        let tiles = desktop.framebuffer().surface_tiles(1024);
        assert_eq!(
            tiles.iter().map(|tile| tile.visible.area()).sum::<usize>(),
            usize::from(width) * usize::from(height)
        );
        assert!(tiles
            .iter()
            .all(|tile| tile.source.width <= 1024 && tile.source.height <= 1024));
    }
    assert!(desktop.resize(16384, 4096).is_err());
    assert_eq!(
        (
            desktop.framebuffer().width(),
            desktop.framebuffer().height()
        ),
        (7680, 2160)
    );
    let update = [
        DecodedRect {
            rect: Rect::new(0, 0, 2, 1),
            payload: RectPayload::Rgba(vec![10, 20, 30, 255, 40, 50, 60, 255]),
        },
        DecodedRect {
            rect: Rect::new(1021, 0, 2, 1),
            payload: RectPayload::CopyRect { src_x: 0, src_y: 0 },
        },
    ];
    assert!(desktop.apply(&update).changed);
    let framebuffer = desktop.framebuffer();
    let tiles = framebuffer.surface_tiles(1024);
    let seam = [30, 20, 10, 255, 60, 50, 40, 255];
    assert!(framebuffer.copy_bgra(tiles[0].source).unwrap()[1021 * 4..1023 * 4] == seam);
    assert!(framebuffer.copy_bgra(tiles[1].source).unwrap()[..8] == seam);
}

#[test]
fn queued_full_video_preserves_prediction_and_skips_only_superseded_pixels() {
    use crate::h264_fixture::{blue, red, SIZE};
    use remote_video_render::SoftwareDesktop;

    let mut desktop = SoftwareDesktop::new(true);
    desktop.resize(SIZE.0, SIZE.1).unwrap();
    let display = Rect::new(0, 0, SIZE.0, SIZE.1);
    let picture = |data: &[u8], keyframe| {
        [DecodedRect {
            rect: display,
            payload: RectPayload::H264 {
                data: data.to_vec(),
                context_id: 0,
                flags: 0,
                reset: keyframe,
                keyframe,
            },
        }]
    };
    let first = picture(red(), true);
    let second = picture(blue(), false);
    let update = desktop.apply_before(&first, &second);
    assert!(!update.changed && !update.h264_disabled);
    assert_eq!(&desktop.framebuffer().as_rgba()[..4], &[0, 0, 0, 255]);
    assert!(desktop.apply(&second).h264_painted);
    let blue = desktop.framebuffer().as_rgba();
    assert!(blue[2] > 200 && blue[0] < 30);

    let reset_only = picture(&[], true);
    assert!(desktop.apply_before(&first, &reset_only).h264_painted);
    let copy = [DecodedRect {
        rect: display,
        payload: RectPayload::CopyRect { src_x: 0, src_y: 0 },
    }];
    assert!(desktop.apply_before(&first, &copy).h264_painted);
    assert!(desktop.framebuffer().as_rgba()[0] > 200);
}

#[test]
fn sparse_4k_strip_updates_reuse_the_other_strips_and_cover_every_seam() {
    let fb = remote_video_render::Framebuffer::new(3840, 2160);
    let tiles = fb.strip_tiles(544);
    let first = remote_core::Rect::new(0, 0, 3840, 544);
    let last = remote_core::Rect::new(0, 1632, 3840, 528);
    let mut y = 0;
    let mut copied = 0;
    for tile in &tiles {
        assert_eq!(tile.visible.y, y);
        assert_eq!(tile.visible.width, 3840);
        assert_eq!(tile.source.intersect(&tile.visible), tile.visible);
        if y != 0 {
            assert!(tile.source.y < y);
        }
        y += tile.visible.height;
        if y != 2160 {
            assert!(tile.source.y + tile.source.height > y);
        }
        if !tile.source.intersect(&first).is_empty() || !tile.source.intersect(&last).is_empty() {
            copied += tile.source.area() * 4;
        }
    }
    assert_eq!(y, 2160);
    assert_eq!(copied, (544 + 528 + 8) * 3840 * 4);
}
