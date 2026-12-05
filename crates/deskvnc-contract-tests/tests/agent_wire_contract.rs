use agent_plane::wire::{
    decode_command, encode, quality, quality_name, read_message, MAX_PAYLOAD, MSG_JSONRPC,
};
use remote_core::{ClientCommand, QualityPreset};

#[test]
fn the_envelope_is_eight_little_endian_bytes_and_then_the_payload() {
    let framed = encode(MSG_JSONRPC, b"{}");
    assert_eq!(framed[0], MSG_JSONRPC);
    assert_eq!(framed[1], 0, "flags are reserved and sent as zero");
    assert_eq!(&framed[2..4], &[0, 0], "reserved is zero");
    assert_eq!(&framed[4..8], &2u32.to_le_bytes());
    assert_eq!(&framed[8..], b"{}");
}

#[tokio::test]
async fn a_message_reads_back_exactly_as_it_was_written() {
    let mut framed = encode(MSG_JSONRPC, b"hello").as_slice().to_vec();
    framed.extend_from_slice(&encode(9, b"a lane this build does not know"));
    let mut cursor = std::io::Cursor::new(framed);

    let (kind, payload) = read_message(&mut cursor).await.unwrap().unwrap();
    assert_eq!(kind, MSG_JSONRPC);
    assert_eq!(payload, b"hello");

    // An unknown msg_type still frames correctly, which is what lets the
    // caller ignore it rather than losing sync with the stream.
    let (kind, _) = read_message(&mut cursor).await.unwrap().unwrap();
    assert_eq!(kind, 9);

    assert!(read_message(&mut cursor).await.unwrap().is_none());
}

#[tokio::test]
async fn an_oversized_length_is_refused_before_anything_is_allocated() {
    let mut header = vec![MSG_JSONRPC, 0, 0, 0];
    header.extend_from_slice(&(MAX_PAYLOAD + 1).to_le_bytes());
    let mut cursor = std::io::Cursor::new(header);
    assert!(read_message(&mut cursor).await.is_err());
}

#[tokio::test]
async fn a_short_header_is_distinct_from_a_clean_end_of_stream() {
    let mut cursor = std::io::Cursor::new([MSG_JSONRPC, 0, 0]);
    let error = read_message(&mut cursor).await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
}

#[test]
fn a_pointer_and_a_key_decode_to_the_commands_a_session_takes() {
    let pointer = decode_command(
        &serde_json::json!({ "kind": "pointer", "x": 10, "y": 20, "buttonMask": 1 }),
    )
    .unwrap();
    assert!(matches!(
        pointer,
        ClientCommand::Pointer {
            x: 10,
            y: 20,
            button_mask: 1
        }
    ));

    let key = decode_command(
        &serde_json::json!({ "kind": "key", "keysym": 97, "keycode": null, "down": true }),
    )
    .unwrap();
    assert!(matches!(
        key,
        ClientCommand::Key {
            keysym: 97,
            keycode: None,
            down: true
        }
    ));
}

#[test]
fn terminal_input_survives_bytes_that_are_not_text() {
    let command =
        decode_command(&serde_json::json!({ "kind": "terminal-input", "bytes": [0, 255, 3] }))
            .unwrap();
    match command {
        ClientCommand::TerminalInput(bytes) => assert_eq!(&bytes[..], &[0u8, 255, 3]),
        other => panic!("expected terminal input, got {other:?}"),
    }
}

/// D7 in one test. There is no way to put a password on this socket, and
/// the refusal says so rather than saying "unknown method", because an
/// agent told the second will look for another spelling.
#[test]
fn a_credential_can_never_cross_this_socket() {
    let refused = decode_command(&serde_json::json!({
        "kind": "provide-credentials", "password": "hunter2"
    }))
    .expect_err("credentials are not carried here");
    assert!(refused.contains("never will be"), "{refused}");
    assert!(!refused.contains("hunter2"), "{refused}");
}

#[test]
fn an_unknown_command_is_an_error_rather_than_a_shrug() {
    let refused = decode_command(&serde_json::json!({ "kind": "teleport" })).unwrap_err();
    assert!(refused.contains("teleport"), "{refused}");
}

/// A preset reported under a name this same wire will not parse is worse
/// than reporting nothing: a client that echoes it back gets a refusal for
/// a value we handed it.
#[test]
fn every_preset_name_parses_back_to_the_preset_it_named() {
    for preset in [
        QualityPreset::Auto,
        QualityPreset::High,
        QualityPreset::Medium,
        QualityPreset::Low,
        QualityPreset::BlackAndWhite,
    ] {
        assert_eq!(quality(quality_name(preset)), Ok(preset));
    }
}

#[test]
fn an_out_of_range_coordinate_is_refused_rather_than_truncated() {
    let refused = decode_command(
        &serde_json::json!({ "kind": "pointer", "x": 70000, "y": 0, "buttonMask": 0 }),
    )
    .unwrap_err();
    assert!(refused.contains("out of range"), "{refused}");
}
