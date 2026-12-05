use remote_core::{AppleEncodingPreference, AppleUpdateMode, Rect, RectPayload, VncOptions};
use remote_video_render::SoftwareDesktop;
use vnc_core::{
    apple::opening_messages_with_encoding,
    encodings::{decode_update_rect, DecoderState},
    types::{encoding, PixelFormat},
};

fn offer(preference: AppleEncodingPreference) -> Vec<i32> {
    let messages = opening_messages_with_encoding(1920, 1080, false, preference);
    assert_eq!(messages[0][0], 2);
    messages[0][4..]
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(i32::from_be_bytes)
        .collect()
}

#[test]
fn apple_screen_sharing_prefers_the_selected_encoding_and_keeps_fallbacks() {
    let full = offer(AppleEncodingPreference::default());
    assert_eq!(full[0], encoding::ZLIB);
    assert!(full.contains(&encoding::RAW));
    assert!(!full.contains(&encoding::APPLE_MVS));
    assert!(!full.contains(&encoding::APPLE_THOUSANDS));
    let thousands = offer(AppleEncodingPreference::Thousands);
    assert_eq!(thousands[0], encoding::APPLE_THOUSANDS);
    assert_eq!(thousands[1..], full);
    let auto = offer(AppleEncodingPreference::Auto);
    assert_eq!(auto[0], encoding::APPLE_MVS);
    assert_eq!(auto[1..], thousands);
    assert_eq!(
        AppleEncodingPreference::parse("adaptive"),
        Some(AppleEncodingPreference::Auto)
    );
}

#[test]
fn apple_push_arms_the_entire_desktop_with_zero_delay() {
    let standard = VncOptions {
        apple_encoding: AppleEncodingPreference::Auto,
        ..VncOptions::default()
    };
    let push = VncOptions {
        apple_update_mode: AppleUpdateMode::Push,
        ..standard.clone()
    };
    let mut expected = vnc_core::apple::opening_messages_with_options(1920, 1080, false, &standard);
    assert_eq!(
        expected[2],
        [9, 0, 0, 1, 255, 255, 255, 255, 0, 0, 0, 0, 7, 128, 4, 56]
    );
    expected[2][4..8].fill(0);
    assert_eq!(
        vnc_core::apple::opening_messages_with_options(1920, 1080, false, &push),
        expected
    );
}

#[test]
fn apple_display_scale_and_precise_scroll_use_native_messages() {
    use vnc_core::apple::wire::{scroll_event, set_display, set_server_scaling};

    assert_eq!(set_display(Some(4)), [0x0d, 0, 0, 0, 0, 0, 0, 4]);
    assert_eq!(set_display(None), [0x0d, 1, 0, 0, 0, 0, 0, 0]);
    assert_eq!(
        set_server_scaling(0.5).unwrap(),
        [0x08, 0, 0x3f, 0xe0, 0, 0, 0, 0, 0, 0]
    );
    assert!(set_server_scaling(f32::NAN).is_none());
    assert!(set_server_scaling(1.25).is_none());
    let message = scroll_event(640, 480, 40., -25.).unwrap();
    assert_eq!(&message[..8], &[0x17, 0, 0, 54, 0, 1, 0, 11]);
    assert_eq!(
        &message[26..34],
        &[(-40i32).to_be_bytes(), (-25i32).to_be_bytes()].concat()
    );
    assert_eq!(&message[50..], &[0, 0, 0, 2, 2, 128, 1, 224]);
}

#[test]
fn apple_layout_uses_wire_framebuffer_size_for_selected_and_combined_displays() {
    // Version 5 body. The second monitor starts at x=1280 points and has a
    // backing resolution of 3200x1800. The framebuffer is server-scaled.
    let mut body = Vec::new();
    for word in [5u16, 2880, 900, 1600, 900] {
        body.extend(word.to_be_bytes());
    }
    body.extend(4u32.to_be_bytes()); // Selected display.
    body.extend(4u32.to_be_bytes()); // Physical console.
    body.extend(2u16.to_be_bytes());
    for (id, edges, flags) in [
        (1u32, [0u16, 0, 800, 1280, 0, 0, 800, 1280], 1u32),
        (4, [0, 1280, 900, 2880, 0, 1280, 1800, 4480], 0),
    ] {
        body.extend([0; 16]);
        body.extend(id.to_be_bytes());
        for edge in edges {
            body.extend(edge.to_be_bytes());
        }
        body.extend(flags.to_be_bytes());
        body.extend([0; 16]);
    }
    let layout = vnc_core::apple::wire::parse_display_layout(&body).unwrap();
    assert_eq!(layout.main().unwrap().id, 1);
    assert_eq!(layout.displays[1].scaled, Rect::new(1280, 0, 1600, 900));
    assert_eq!(layout.displays[1].global, Rect::new(1280, 0, 3200, 1800));
    assert_eq!(layout.sizes(), Some(((1600, 900), (1600, 900))));

    body[10..14].copy_from_slice(&u32::MAX.to_be_bytes());
    body[6..8].copy_from_slice(&4480u16.to_be_bytes());
    body[8..10].copy_from_slice(&1800u16.to_be_bytes());
    let combined = vnc_core::apple::wire::parse_display_layout(&body).unwrap();
    assert_eq!(combined.sizes(), Some(((4480, 1800), (2880, 900))));
}

pub(super) fn wire_body(body: &[u8]) -> Vec<u8> {
    let mut wire = (body.len() as u32).to_be_bytes().to_vec();
    wire.extend_from_slice(body);
    wire
}

#[tokio::test]
async fn thousands_decodes_big_endian_rgb555_with_its_own_persistent_zlib_window() {
    // Two Z_SYNC_FLUSH chunks from the same zlib stream, each inflating to
    // [0xfc00, 0x03e0, 0x001f, 0x4210] repeated 64 times. The second refers
    // back to the first, which has the high padding bit set on red.
    let first = [
        120, 156, 250, 195, 192, 252, 128, 65, 222, 73, 224, 207, 40, 61, 34, 105, 0, 0, 0, 0, 255,
        255,
    ];
    let second = [26, 165, 71, 54, 13, 0, 0, 0, 255, 255];
    let expected = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 132, 132, 132, 255,
    ]
    .repeat(64);
    let mut state = DecoderState::new(PixelFormat::bgra8888());
    for compressed in [first.as_slice(), second.as_slice()] {
        let wire = wire_body(compressed);
        let mut reader = wire.as_slice();
        let decoded = decode_update_rect(
            &mut state,
            &mut reader,
            (256, 1),
            Rect::new(0, 0, 256, 1),
            encoding::APPLE_THOUSANDS,
        )
        .await
        .unwrap();
        assert!(reader.is_empty());
        let mut rects = decoded.into_rects();
        assert!(
            matches!(rects.next().unwrap().payload, RectPayload::Rgba(pixels) if pixels == expected)
        );
        assert!(rects.next().is_none());
    }
    state.reset();
    assert!(decode_update_rect(
        &mut state,
        &mut wire_body(&second).as_slice(),
        (256, 1),
        Rect::new(0, 0, 256, 1),
        encoding::APPLE_THOUSANDS
    )
    .await
    .is_err());
}

#[tokio::test]
async fn thousands_rejects_bad_inflated_size_and_truncated_wire_payload() {
    // A standalone zlib member with four RGB555 words.
    let member = [
        120, 156, 171, 97, 96, 126, 192, 32, 239, 36, 0, 0, 9, 75, 1, 209,
    ];
    let wire = wire_body(&member);
    for (width, input) in [
        (3, wire.as_slice()),
        (5, wire.as_slice()),
        (4, &wire[..wire.len() - 1]),
    ] {
        let mut state = DecoderState::new(PixelFormat::bgra8888());
        assert!(decode_update_rect(
            &mut state,
            &mut &*input,
            (width, 1),
            Rect::new(0, 0, width, 1),
            encoding::APPLE_THOUSANDS
        )
        .await
        .is_err());
    }
}

fn bits(text: &str) -> Vec<u8> {
    let binary: Vec<_> = text.bytes().filter(|b| matches!(b, b'0' | b'1')).collect();
    binary
        .chunks(8)
        .map(|byte| {
            byte.iter()
                .enumerate()
                .fold(0, |value, (i, bit)| value | ((bit - b'0') << (7 - i)))
        })
        .collect()
}

pub(super) fn mvs_tables() -> Vec<u8> {
    let mut body = vec![1; 129];
    body[0] = 2;
    body
}

pub(super) fn mvs_full(commands: &str, data: &str) -> Vec<u8> {
    let commands = bits(&format!("0 {commands} 01101101"));
    let offset = (6 + commands.len()) as u32;
    let mut body = vec![0, 3, 5];
    body.extend_from_slice(&offset.to_be_bytes()[1..]);
    body.extend(commands);
    body.extend(bits(&format!("{data} 01101101")));
    body
}

async fn mvs(
    state: &mut DecoderState,
    area: Rect,
    body: &[u8],
) -> vnc_core::error::Result<Vec<remote_core::DecodedRect>> {
    let wire = wire_body(body);
    let mut reader = wire.as_slice();
    let result = decode_update_rect(state, &mut reader, (16, 8), area, encoding::APPLE_MVS).await?;
    assert!(reader.is_empty());
    Ok(result.into_rects().collect())
}

#[tokio::test]
async fn adaptive_refines_a_dct_tile_and_reuses_it_from_the_cache() {
    let mut state = DecoderState::new(PixelFormat::bgra8888());
    let mut desktop = SoftwareDesktop::new(true);
    desktop.resize(16, 8).unwrap();
    assert!(mvs(&mut state, Rect::new(0, 0, 0, 0), &mvs_tables())
        .await
        .unwrap()
        .is_empty());

    // A flat DCT tile (Y DC = -8, no AC), followed by a white tile.
    let body = mvs_full("1010 0000", "000 00 00 11100000 0010");
    let rects = mvs(&mut state, Rect::new(0, 0, 16, 8), &body)
        .await
        .unwrap();
    assert_eq!(rects.len(), 1, "adjacent tiles form one row band");
    assert!(desktop.apply(&rects).changed);
    assert_eq!(&desktop.framebuffer().as_rgba()[..4], &[127, 127, 127, 255]);
    assert_eq!(&desktop.framebuffer().as_rgba()[32..36], &[255; 4]);

    // Refine only the first tile, storing its coefficients as cache entry 1.
    let mut body = vec![1, 14, 19];
    body.extend(bits("01 000000 01010 01010 00 01101101 01110110 01110011"));
    let patches = mvs(&mut state, Rect::new(0, 0, 16, 8), &body)
        .await
        .unwrap();
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].rect, Rect::new(0, 0, 8, 8));
    desktop.apply(&patches);
    let cached = mvs(&mut state, Rect::new(8, 0, 8, 8), &mvs_full("1110", ""))
        .await
        .unwrap();
    assert!(desktop.apply(&cached).changed);
    assert_eq!(
        desktop.framebuffer().as_rgba(),
        [127, 127, 127, 255].repeat(128)
    );
}

#[tokio::test]
async fn adaptive_refinement_restores_detail_to_a_previously_painted_tile() {
    let mut state = DecoderState::new(PixelFormat::bgra8888());
    let mut desktop = SoftwareDesktop::new(true);
    desktop.resize(16, 8).unwrap();
    let mut tables = mvs_tables();
    tables[2] = 16; // Quantization weight of the first horizontal AC coefficient.
    mvs(&mut state, Rect::new(0, 0, 0, 0), &tables)
        .await
        .unwrap();
    let tile = Rect::new(0, 0, 8, 8);
    let full = mvs_full("1010", "000 00 00 00 010 0010");
    assert!(
        desktop
            .apply(&mvs(&mut state, tile, &full).await.unwrap())
            .changed
    );
    assert_eq!(&desktop.framebuffer().as_rgba()[..4], &[150, 150, 150, 255]);

    // The full tile's first AC coefficient was 8. The refinement adds
    // three low bits, giving a coefficient of 15 and greater contrast.
    let mut partial = vec![1, 14, 19];
    partial.extend(bits("01 000001 111 01010 01010 01101101 01110110 01110011"));
    assert!(
        desktop
            .apply(&mvs(&mut state, tile, &partial).await.unwrap())
            .changed
    );
    assert_eq!(&desktop.framebuffer().as_rgba()[..4], &[170, 170, 170, 255]);
}

#[tokio::test]
async fn adaptive_requires_tables_and_refuses_out_of_bounds_or_incomplete_updates() {
    let mut state = DecoderState::new(PixelFormat::bgra8888());
    let tile = Rect::new(0, 0, 8, 8);
    let white = mvs_full("0000", "");
    assert!(mvs(&mut state, tile, &white).await.is_err());
    for (area, body) in [
        (Rect::new(9, 0, 8, 8), white.clone()),
        (tile, mvs_full("0001 0000", "")), // two tiles in a one-tile rect
        (tile, white[..white.len() - 1].to_vec()),
        (tile, vec![0, 3, 5, 0, 0, 2, 0, 0x6d]),
    ] {
        state.reset();
        mvs(&mut state, Rect::new(0, 0, 0, 0), &mvs_tables())
            .await
            .unwrap();
        assert!(mvs(&mut state, area, &body).await.is_err());
    }
    state.reset();
    assert!(mvs(&mut state, tile, &white).await.is_err());
}

#[test]
fn adaptive_rejects_chroma_ahead_of_the_end_of_a_tile() {
    use remote_video_decode::apple_mvs::{Decoder, Error, MvsRect};

    let area = MvsRect {
        x: 0,
        y: 0,
        width: 8,
        height: 8,
    };
    let mut decoder = Decoder::new();
    decoder.resize(8, 8).unwrap();
    decoder.decode(area, &mvs_tables()).unwrap();
    decoder
        .decode(area, &mvs_full("1010", "000 00 00 00 010 0010"))
        .unwrap();

    // Chroma has 63 AC slots after its DC. Four 16-zero runs exceed the tile.
    let zero_run = "11111111001";
    let mut partial = vec![1, 64, 19];
    partial.extend(bits(&format!(
        "01 000000 0 {} 0 1010 01101101 01110110 01110011",
        zero_run.repeat(4)
    )));
    assert!(matches!(
        decoder.decode(area, &partial),
        Err(Error::Coefficients)
    ));
}

#[test]
fn adaptive_refinement_copies_from_the_previous_tile_of_a_cropped_update() {
    use remote_video_decode::apple_mvs::{Decoder, MvsPatch, MvsRect};

    let mut decoder = Decoder::new();
    decoder.resize(24, 16).unwrap();
    let area = MvsRect {
        x: 0,
        y: 0,
        width: 16,
        height: 16,
    };
    decoder
        .decode(
            MvsRect {
                width: 0,
                height: 0,
                ..area
            },
            &mvs_tables(),
        )
        .unwrap();
    // At the start of row two, the previous tile in the update is at x=8.
    // The full framebuffer also has a tile at x=16, outside this update.
    decoder
        .decode(area, &mvs_full("0000 0000 0010 0000", ""))
        .unwrap();
    let mut partial = vec![1, 14, 19];
    partial.extend(bits("00 00 10 00 01101101 01110110 01110011"));
    assert_eq!(
        decoder.decode(area, &partial).unwrap(),
        [MvsPatch::Copy {
            area: MvsRect {
                x: 0,
                y: 8,
                width: 8,
                height: 8
            },
            x: 8,
            y: 0,
        }]
    );
}
