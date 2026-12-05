use remote_core::{ClientCommand, CursorShape, DecodedRect, Rect, RectPayload};
use remote_frame_ipc::{
    decode_input, decode_jpeg_rects, encode_cursor, encode_frame, encode_pty, encoded_rect_len,
    FMT_COPY_RECT, FMT_H264, FMT_RGBA, H264_CTX_KEYFRAME, H264_CTX_RESET, MSG_FRAME, MSG_PTY,
    PTY_STREAM_OUTPUT, PTY_STREAM_RESET,
};

const H264_HEADER_LEN: usize = 12;
const TERMINAL_HEADER_LEN: usize = 8;

#[test]
fn cursor_packet_keeps_hotspot_and_pixels_in_the_mobile_wire_layout() {
    let shape = CursorShape {
        width: 2,
        height: 1,
        hotspot_x: 1,
        hotspot_y: 0,
        pixels: vec![0x40, 0x80, 0xc0, 0xff, 0xff, 0xc0, 0x80, 0x40],
    };
    assert_eq!(
        encode_cursor(&shape),
        [2, 0, 2, 0, 1, 0, 1, 0, 0, 0, 0x40, 0x80, 0xc0, 0xff, 0xff, 0xc0, 0x80, 0x40],
    );
}

fn raw(x: u16, y: u16, w: u16, h: u16) -> DecodedRect {
    DecodedRect {
        rect: Rect::new(x, y, w, h),
        payload: RectPayload::Rgba(vec![0u8; w as usize * h as usize * 4]),
    }
}

fn jpeg(x: u16, y: u16, w: u16, h: u16, tag: u8) -> DecodedRect {
    DecodedRect {
        rect: Rect::new(x, y, w, h),
        payload: RectPayload::Jpeg(vec![tag; 16]),
    }
}

fn copy_rect(x: u16, y: u16, w: u16, h: u16) -> DecodedRect {
    DecodedRect {
        rect: Rect::new(x, y, w, h),
        payload: RectPayload::CopyRect { src_x: 0, src_y: 0 },
    }
}

fn h264(x: u16, y: u16, w: u16, h: u16) -> DecodedRect {
    DecodedRect {
        rect: Rect::new(x, y, w, h),
        payload: RectPayload::H264 {
            data: vec![0, 0, 0, 1, 0x65],
            flags: 0,
            context_id: 0,
            reset: false,
            keyframe: true,
        },
    }
}

/// The whole point: a backlog of full-screen updates collapses onto the
/// newest one, because each of them paints over every pixel the previous
/// one painted. Without this, playing video makes the renderer upload
/// several megabytes per frame for pixels that are overwritten a
/// millisecond later, and the picture the user is steering by falls
/// seconds behind their mouse.
#[test]
fn encoded_rect_len_matches_what_encode_frame_writes() {
    let rects = vec![
        raw(0, 0, 4, 4),
        jpeg(0, 0, 8, 8, 7),
        copy_rect(0, 0, 8, 8),
        h264(0, 0, 16, 16),
    ];
    let sum: usize = rects.iter().map(encoded_rect_len).sum();
    let encoded = encode_frame(&rects, &Rect::new(0, 0, 16, 16));
    assert_eq!(encoded.len(), 12 + sum);
}

#[test]
fn frame_roundtrip_layout() {
    let rects = vec![
        DecodedRect {
            rect: Rect::new(1, 2, 2, 1),
            payload: RectPayload::Rgba(vec![0xAA; 8]),
        },
        DecodedRect {
            rect: Rect::new(10, 20, 30, 40),
            payload: RectPayload::CopyRect { src_x: 7, src_y: 9 },
        },
    ];
    let damage = Rect::new(1, 2, 39, 58);
    let buf = encode_frame(&rects, &damage);

    assert_eq!(buf[0], MSG_FRAME);
    assert_eq!(u16::from_le_bytes([buf[2], buf[3]]), 2); // rect_count
    assert_eq!(u16::from_le_bytes([buf[4], buf[5]]), 1); // damage_x
    assert_eq!(u16::from_le_bytes([buf[10], buf[11]]), 58); // damage_h
                                                            // first rect header at 12
    assert_eq!(u16::from_le_bytes([buf[12], buf[13]]), 1); // x
    assert_eq!(buf[20], FMT_RGBA);
    assert_eq!(u32::from_le_bytes([buf[22], buf[23], buf[24], buf[25]]), 8);
    // second rect follows 8-byte payload
    let r2 = 12 + 14 + 8;
    assert_eq!(u16::from_le_bytes([buf[r2], buf[r2 + 1]]), 10);
    assert_eq!(buf[r2 + 8], FMT_COPY_RECT);
    assert_eq!(
        u16::from_le_bytes([buf[r2 + 14], buf[r2 + 15]]),
        7 // src_x
    );
    assert_eq!(buf.len(), r2 + 14 + 4);
}

/// The H.264 rect payload is `[u32 flags][u32 context_id][u32 ctx_flags]`
/// followed by the Annex-B bytes, all little-endian.
#[test]
fn h264_rect_layout() {
    let annexb = vec![0u8, 0, 0, 1, 0x65, 0x88];
    let rects = vec![DecodedRect {
        rect: Rect::new(0, 0, 64, 32),
        payload: RectPayload::H264 {
            data: annexb.clone(),
            flags: 2,
            context_id: 7,
            reset: true,
            keyframe: true,
        },
    }];
    let buf = encode_frame(&rects, &Rect::new(0, 0, 64, 32));
    let p = 12; // rect header offset
    assert_eq!(buf[p + 8], FMT_H264);
    let payload_len = u32::from_le_bytes([buf[p + 10], buf[p + 11], buf[p + 12], buf[p + 13]]);
    assert_eq!(payload_len as usize, H264_HEADER_LEN + annexb.len());
    let body = &buf[p + 14..];
    assert_eq!(u32::from_le_bytes(body[0..4].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(body[4..8].try_into().unwrap()), 7);
    assert_eq!(
        u32::from_le_bytes(body[8..12].try_into().unwrap()),
        H264_CTX_RESET | H264_CTX_KEYFRAME
    );
    assert_eq!(&body[12..], &annexb[..]);

    // A zero-length control message still carries the 12-byte prefix.
    let ctrl = vec![DecodedRect {
        rect: Rect::new(0, 0, 64, 32),
        payload: RectPayload::H264 {
            data: Vec::new(),
            flags: 3,
            context_id: 0,
            reset: true,
            keyframe: false,
        },
    }];
    let buf = encode_frame(&ctrl, &Rect::new(0, 0, 64, 32));
    assert_eq!(buf.len(), 12 + 14 + H264_HEADER_LEN);
}

#[test]
fn input_decode() {
    let mut body = vec![0u8];
    body.extend_from_slice(&100u16.to_le_bytes());
    body.extend_from_slice(&200u16.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.push(1);
    body.push(1);
    body.extend_from_slice(&0xFF0Du32.to_le_bytes()); // keysym Return
    body.extend_from_slice(&0u32.to_le_bytes()); // no keycode
    body.push(2);

    let cmds = decode_input(&body).expect("valid body");
    assert_eq!(cmds.len(), 3);
    assert!(matches!(
        cmds[0],
        ClientCommand::Pointer {
            x: 100,
            y: 200,
            button_mask: 1
        }
    ));
    assert!(matches!(
        cmds[1],
        ClientCommand::Key {
            keysym: 0xFF0D,
            keycode: None,
            down: true
        }
    ));
    assert!(matches!(cmds[2], ClientCommand::ReleaseAllKeys));
    assert!(decode_input(&[9]).is_err());
    assert!(decode_input(&[0, 1]).is_err());
}

/// Byte-for-byte replicas of what `the webview input encoder` writes. These
/// pin the layouts the webview actually emits, in particular that a
/// pointer event is 7 bytes with NO padding byte after `kind`.
#[test]
fn decodes_exact_webview_packets() {
    // sendWheel(): one 14-byte body = two concatenated 7-byte pointer
    // events (button press, then release back to the resting mask).
    let wheel: [u8; 14] = [
        0, 0x2C, 0x01, 0x90, 0x01, 0x08, 0x00, // x=300 y=400 mask=1<<3
        0, 0x2C, 0x01, 0x90, 0x01, 0x00, 0x00, // same point, mask=0
    ];
    let cmds = decode_input(&wheel).expect("wheel body");
    assert_eq!(cmds.len(), 2, "a 14-byte body must be exactly two events");
    assert!(matches!(
        cmds[0],
        ClientCommand::Pointer {
            x: 300,
            y: 400,
            button_mask: 8
        }
    ));
    assert!(matches!(
        cmds[1],
        ClientCommand::Pointer {
            x: 300,
            y: 400,
            button_mask: 0
        }
    ));

    // releaseAllLocal(): kind 2 followed by a pointer reset = 8 bytes.
    let release: [u8; 8] = [2, 0, 0x0A, 0x00, 0x14, 0x00, 0x00, 0x00];
    let cmds = decode_input(&release).expect("release body");
    assert_eq!(cmds.len(), 2);
    assert!(matches!(cmds[0], ClientCommand::ReleaseAllKeys));
    assert!(matches!(
        cmds[1],
        ClientCommand::Pointer {
            x: 10,
            y: 20,
            button_mask: 0
        }
    ));

    // The old 8-byte padded pointer layout must NOT round-trip: the stray
    // pad byte shifts every field and leaves a trailing unknown kind.
    let padded: [u8; 8] = [0, 0, 0x2C, 0x01, 0x90, 0x01, 0x01, 0x00];
    match decode_input(&padded) {
        Err(_) => {}
        Ok(cmds) => assert!(
            !matches!(
                cmds.first(),
                Some(ClientCommand::Pointer {
                    x: 300,
                    y: 400,
                    button_mask: 1
                })
            ),
            "the padded layout must not decode to the intended pointer"
        ),
    }
}

#[test]
fn pty_frame_roundtrip_layout() {
    let payload = b"hello from the shell\n";
    let buf = encode_pty(PTY_STREAM_OUTPUT, payload);

    assert_eq!(buf[0], MSG_PTY);
    assert_eq!(buf[1], PTY_STREAM_OUTPUT);
    assert_eq!(u16::from_le_bytes([buf[2], buf[3]]), 0); // reserved
    assert_eq!(
        u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
        payload.len() as u32
    );
    assert_eq!(buf.len(), TERMINAL_HEADER_LEN + payload.len());
    assert_eq!(&buf[TERMINAL_HEADER_LEN..], &payload[..]);
}

#[test]
fn pty_reset_stream_is_distinguishable_from_output_stream() {
    let payload = b"\x1b[!p\x1b(B\x1b[0m\x1b[r";
    let output = encode_pty(PTY_STREAM_OUTPUT, payload);
    let reset = encode_pty(PTY_STREAM_RESET, payload);

    assert_eq!(output[1], PTY_STREAM_OUTPUT);
    assert_eq!(reset[1], PTY_STREAM_RESET);
    assert_ne!(output[1], reset[1]);
    // Everything else about the two frames is identical: only the
    // `stream` byte tells the webview this is a reset, not output.
    assert_eq!(output[0], reset[0]);
    assert_eq!(
        &output[TERMINAL_HEADER_LEN..],
        &reset[TERMINAL_HEADER_LEN..]
    );
}

#[test]
fn pty_empty_payload_encodes_and_decodes_cleanly() {
    let buf = encode_pty(PTY_STREAM_OUTPUT, &[]);
    assert_eq!(buf.len(), TERMINAL_HEADER_LEN);
    assert_eq!(u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]), 0);
}

#[test]
fn terminal_input_decodes_to_client_command_with_exact_payload() {
    let payload = b"echo hi\n";
    let mut body = vec![3u8];
    body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    body.extend_from_slice(payload);

    let cmds = decode_input(&body).expect("valid terminal input body");
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        ClientCommand::TerminalInput(bytes) => assert_eq!(&bytes[..], &payload[..]),
        other => panic!("expected TerminalInput, got {other:?}"),
    }
}

#[test]
fn terminal_resize_decodes_to_cols_and_rows() {
    let mut body = vec![4u8];
    body.extend_from_slice(&80u16.to_le_bytes());
    body.extend_from_slice(&24u16.to_le_bytes());

    let cmds = decode_input(&body).expect("valid resize body");
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        cmds[0],
        ClientCommand::ResizeTerminal { cols: 80, rows: 24 }
    ));
}

/// A terminal-input event sandwiched between a pointer and a key event
/// must not desynchronize the walk: the loop has to advance by exactly
/// `5 + len` bytes for kind 3, not some fixed width.
#[test]
fn several_commands_concatenated_including_a_terminal_one_all_decode() {
    let mut body = vec![0u8]; // pointer
    body.extend_from_slice(&5u16.to_le_bytes());
    body.extend_from_slice(&6u16.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());

    body.push(3); // terminal input, 3-byte payload
    let payload = b"ls\n";
    body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    body.extend_from_slice(payload);

    body.push(1); // key
    body.push(1);
    body.extend_from_slice(&0x61u32.to_le_bytes()); // keysym 'a'
    body.extend_from_slice(&0u32.to_le_bytes());

    body.push(4); // resize
    body.extend_from_slice(&132u16.to_le_bytes());
    body.extend_from_slice(&43u16.to_le_bytes());

    let cmds = decode_input(&body).expect("valid concatenated body");
    assert_eq!(cmds.len(), 4);
    assert!(matches!(
        cmds[0],
        ClientCommand::Pointer {
            x: 5,
            y: 6,
            button_mask: 0
        }
    ));
    match &cmds[1] {
        ClientCommand::TerminalInput(bytes) => assert_eq!(&bytes[..], &payload[..]),
        other => panic!("expected TerminalInput, got {other:?}"),
    }
    assert!(matches!(
        cmds[2],
        ClientCommand::Key {
            keysym: 0x61,
            keycode: None,
            down: true
        }
    ));
    assert!(matches!(
        cmds[3],
        ClientCommand::ResizeTerminal {
            cols: 132,
            rows: 43
        }
    ));
}

#[test]
fn truncated_terminal_input_body_returns_err_not_panic() {
    // kind byte plus a full u32 len, but the promised payload is missing
    // entirely.
    let mut body = vec![3u8];
    body.extend_from_slice(&10u32.to_le_bytes());
    assert!(decode_input(&body).is_err());

    // kind byte with not even a full length field.
    assert!(decode_input(&[3, 1, 0]).is_err());
}

#[test]
fn terminal_input_len_larger_than_remaining_body_returns_err_not_panic() {
    let mut body = vec![3u8];
    body.extend_from_slice(&100u32.to_le_bytes()); // claims 100 bytes
    body.extend_from_slice(b"only nine"); // actually provides 9
    assert!(decode_input(&body).is_err());
}

#[test]
fn oversized_terminal_input_payload_is_rejected() {
    let mut body = vec![3u8];
    let len = 64 * 1024 + 1u32;
    body.extend_from_slice(&len.to_le_bytes());
    body.resize(5 + len as usize, 0);
    assert!(decode_input(&body).is_err());
}

/// The whole point of a binary channel over base64 JSON: raw 0xff bytes
/// and embedded NUL bytes, neither of which survives a JSON string,
/// must come through byte-exact.
#[test]
fn binary_payload_with_0xff_bytes_and_embedded_nulls_survives_exactly() {
    let payload: Vec<u8> = vec![0xFF, 0x00, 0x01, 0xFF, 0x00, 0x80, 0xFF, 0x00];
    let mut body = vec![3u8];
    body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    body.extend_from_slice(&payload);

    let cmds = decode_input(&body).expect("valid binary payload");
    match &cmds[0] {
        ClientCommand::TerminalInput(bytes) => assert_eq!(&bytes[..], &payload[..]),
        other => panic!("expected TerminalInput, got {other:?}"),
    }

    // Same bytes through encode_pty, the outbound direction.
    let buf = encode_pty(PTY_STREAM_OUTPUT, &payload);
    assert_eq!(&buf[TERMINAL_HEADER_LEN..], &payload[..]);
}

#[test]
fn jpeg_rects_are_decoded_to_rgba_before_the_webview_sees_them() {
    let rects = vec![
        raw(0, 0, 2, 2),
        DecodedRect {
            rect: Rect::new(8, 8, 8, 8),
            payload: RectPayload::Jpeg(include_bytes!("fixtures/red-blue-8x8.jpg").to_vec()),
        },
    ];
    let out = decode_jpeg_rects(rects);
    assert_eq!(out.len(), 2);
    assert!(matches!(out[0].payload, RectPayload::Rgba(_)));
    match &out[1].payload {
        RectPayload::Rgba(px) => {
            assert_eq!(px.len(), 8 * 8 * 4);
            // Left column is red, right column is blue; alpha is opaque.
            assert!(
                px[0] > 200 && px[2] < 60 && px[3] == 255,
                "left: {:?}",
                &px[..4]
            );
            let r = 7 * 4;
            assert!(px[r] < 60 && px[r + 2] > 200, "right: {:?}", &px[r..r + 4]);
        }
        other => panic!("expected the jpeg to become rgba, got {other:?}"),
    }
    assert_eq!(out[1].rect, Rect::new(8, 8, 8, 8));
}

#[test]
fn a_jpeg_that_will_not_decode_is_passed_through_for_the_webview() {
    let out = decode_jpeg_rects(vec![jpeg(0, 0, 4, 4, 0xAB)]);
    assert!(matches!(&out[0].payload, RectPayload::Jpeg(b) if b == &vec![0xAB; 16]));
}

#[test]
fn a_jpeg_whose_size_disagrees_with_its_rect_is_passed_through() {
    // The fixture is 8x8; the rect claims 4x4. Converting would either
    // truncate or overrun the rect, so the webview keeps the decision.
    let out = decode_jpeg_rects(vec![DecodedRect {
        rect: Rect::new(0, 0, 4, 4),
        payload: RectPayload::Jpeg(include_bytes!("fixtures/red-blue-8x8.jpg").to_vec()),
    }]);
    assert!(matches!(out[0].payload, RectPayload::Jpeg(_)));
}
