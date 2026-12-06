use std::io::{Cursor, Read};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vnc_core::apple::{media::MediaSetup, ContentKeys, RecordStream};
use vnc_core::encodings::DecoderState;
use vnc_core::proto::pseudo::{read_pseudo_rect, PseudoRect};
use vnc_core::{PixelFormat, Rect, VncError};

// SetMediaConfiguration (28) and SetDisplayConfiguration (29) in the
// ServerInit command bitmap. The most significant bit names the first command.
const COMMANDS: [u8; 16] = [0, 0, 0, 0x0c, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const MEDIA: i32 = 1010;
const LAYOUT: i32 = 1105;
const PORTS: &str = "0001000300000000170c00000001170d0000000100000000000000000000000000000000";
const AUDIO: &[u8] = include_bytes!("fixtures/apple-avconference-audio.bplist");
const AVC: &[u8] = include_bytes!("fixtures/apple-avconference-avc.bplist");
const HEVC: &[u8] = include_bytes!("fixtures/apple-avconference-hevc.bplist");

fn answer(audio: &[u8], video: &[u8]) -> Vec<u8> {
    let mut body = vec![0, 2, 0, 3, 0, 0, 0, 0];
    body.extend_from_slice(&(audio.len() as u16).to_be_bytes());
    body.extend_from_slice(&(video.len() as u16).to_be_bytes());
    body.extend_from_slice(&[0; 6]);
    body.extend_from_slice(audio);
    body.extend_from_slice(video);
    body
}
const BUSY: &str = "00030003000000000000000100000001";

fn record_peers() -> (RecordStream, RecordStream) {
    let (a, b) = tokio::io::duplex(8192);
    let fixture = ContentKeys {
        generation: 1,
        key: [0x33; 16],
        iv: [0x44; 16],
    };
    (
        RecordStream::new(Box::pin(a), &fixture).0,
        RecordStream::new(Box::pin(b), &fixture).0,
    )
}

async fn client_message(mac: &mut RecordStream, expected: u8) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(2), async {
        assert_eq!(mac.read_u8().await.unwrap(), expected);
        assert_eq!(mac.read_u8().await.unwrap(), 0);
        let size = usize::from(mac.read_u16().await.unwrap());
        let mut body = vec![0; if expected == 2 { size * 4 } else { size }];
        mac.read_exact(&mut body).await.unwrap();
        body
    })
    .await
    .expect("expected a complete client message")
}

async fn server_rectangle(
    mac: &mut RecordStream,
    viewer: &mut RecordStream,
    encoding: i32,
    body: &[u8],
) -> PseudoRect {
    // Transmit one RFB rectangle body on the server's outbound record stream.
    // The test names the header's encoding at the public pseudo-rect boundary.
    let mut wire = (body.len() as u16).to_be_bytes().to_vec();
    wire.extend_from_slice(body);
    mac.write_all(&wire).await.unwrap();
    mac.flush().await.unwrap();
    let pf = PixelFormat::bgra8888();
    read_pseudo_rect(
        viewer,
        Rect::new(0, 0, 0, 0),
        encoding,
        &pf,
        &mut DecoderState::new(pf),
    )
    .await
    .unwrap()
}

fn layout(virtual_session: bool) -> [u8; 76] {
    let mut out = [0u8; 76];
    out[..2].copy_from_slice(&5u16.to_be_bytes());
    for (offset, value) in [(2, 1920u16), (4, 1080), (6, 3840), (8, 2160), (18, 1)] {
        out[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
    }
    out[10..14].copy_from_slice(&u32::MAX.to_be_bytes());
    out[17] = if virtual_session { 0x05 } else { 0x04 };
    out[20..28].copy_from_slice(&2f64.to_be_bytes());
    out[28..36].copy_from_slice(&1f64.to_be_bytes());
    for (offset, value) in [(44, 1080u16), (46, 1920), (52, 2160), (54, 3840)] {
        out[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
    }
    out[59] = 1;
    out
}

fn inspect_offer_plist(bytes: &[u8], mode: u64) -> (String, Vec<u8>) {
    assert_eq!(&bytes[..8], b"bplist00");
    let dict = plist::Value::from_reader(Cursor::new(bytes))
        .unwrap()
        .into_dictionary()
        .unwrap();
    assert_eq!(dict.len(), 4);
    assert_eq!(
        dict["avcMediaStreamNegotiatorMode"].as_unsigned_integer(),
        Some(mode)
    );
    let blob = dict["avcMediaStreamNegotiatorMediaBlob"].as_data().unwrap();
    let mut protobuf = Vec::new();
    flate2::read::ZlibDecoder::new(blob)
        .read_to_end(&mut protobuf)
        .unwrap();
    let call_id = dict["avcMediaStreamOptionCallID"]
        .as_string()
        .unwrap()
        .to_owned();
    (call_id, protobuf)
}

#[tokio::test]
async fn high_performance_waits_for_the_virtual_layout_and_ports_before_one_encrypted_offer() {
    let (mut viewer, mut mac) = record_peers();
    let mut setup = MediaSetup::start(&mut viewer, &COMMANDS).await.unwrap();
    let display = client_message(&mut mac, 0x1d).await;
    assert_eq!(display.len(), 304);
    assert_eq!(display[2..4], 1u16.to_be_bytes()); // one display
    assert_eq!(&display[10..40], b"Screen Sharing Virtual Display");
    assert_eq!(display[162..164], 5u16.to_be_bytes());
    assert_eq!(display[164..168], 3840u32.to_be_bytes());
    assert_eq!(display[168..172], 2160u32.to_be_bytes());
    assert_eq!(display[172..176], 1920u32.to_be_bytes());
    assert_eq!(display[176..180], 1080u32.to_be_bytes());
    assert_eq!(display[180..188], 60f64.to_be_bytes());
    let encodings = client_message(&mut mac, 2).await;
    assert_eq!(encodings[..4], MEDIA.to_be_bytes());
    assert!(encodings
        .as_chunks::<4>()
        .0
        .contains(&0x44di32.to_be_bytes()));
    assert!(encodings.as_chunks::<4>().0.contains(&LAYOUT.to_be_bytes()));

    let early = server_rectangle(
        &mut mac,
        &mut viewer,
        MEDIA,
        &answer(
            AUDIO,
            if remote_video_hevc::available() {
                HEVC
            } else {
                AVC
            },
        ),
    )
    .await;
    setup.observe(&early).unwrap();
    assert!(setup.agreement().is_none());
    let ports = server_rectangle(&mut mac, &mut viewer, MEDIA, &hex::decode(PORTS).unwrap()).await;
    setup.observe(&ports).unwrap();
    let physical = server_rectangle(&mut mac, &mut viewer, LAYOUT, &layout(false)).await;
    setup.observe(&physical).unwrap();
    assert!(setup.ports_to_bind().is_none());
    assert!(!setup.send_offer(&mut viewer).await.unwrap());

    let virtual_layout = server_rectangle(&mut mac, &mut viewer, LAYOUT, &layout(true)).await;
    setup.observe(&virtual_layout).unwrap();
    let ports = setup.ports_to_bind().unwrap();
    assert_eq!((ports.audio.get(), ports.video.get()), (5900, 5901));
    assert!(setup.send_offer(&mut viewer).await.unwrap());
    assert!(!setup.send_offer(&mut viewer).await.unwrap());
    let offer = client_message(&mut mac, 0x1c).await;
    assert_eq!(&offer[..6], &[0, 3, 0, 0, 0, 0]);
    assert_eq!(&offer[10..16], &[0; 6]);
    let audio_len = usize::from(u16::from_be_bytes([offer[6], offer[7]]));
    let video_len = usize::from(u16::from_be_bytes([offer[8], offer[9]]));
    let audio_end = 124 + audio_len;
    let video_at = audio_end + 92;
    assert_eq!(offer.len() - video_at, video_len);
    let (audio_id, audio_blob) = inspect_offer_plist(&offer[124..audio_end], 8);
    let (video_id, video_blob) = inspect_offer_plist(&offer[video_at..], 7);
    assert_eq!(audio_id, video_id);
    assert!(audio_blob.windows(3).any(|b| b == [0x20, 0x80, 0x20])); // AAC-ELD mask 0x1000
    let (pt, tiles) = if remote_video_hevc::available() {
        (100, 4)
    } else {
        (123, 1)
    };
    assert!(video_blob.windows(2).any(|bytes| bytes == [0x08, pt]));
    assert!(video_blob
        .windows(8)
        .any(|bytes| bytes == [0x20, 0x80, 0x1e, 0x28, 0xf0, 0x10, 0x30, tiles]));

    setup.observe(&early).unwrap(); // same reply is valid once an offer is out
    setup.observe(&early).unwrap(); // duplicate answer is harmless
    let agreement = setup.agreement().unwrap();
    assert_eq!(agreement.backing_size, (3840, 2160));
    assert_eq!(agreement.ports, ports);
    assert!(agreement.audio.send_master() == &offer[32..78]);
    assert!(agreement.audio.receive_master() == &offer[78..124]);
    assert!(agreement.video.send_master() == &offer[audio_end..audio_end + 46]);
    assert!(agreement.video.receive_master() == &offer[audio_end + 46..video_at]);
    assert!(!setup.send_offer(&mut viewer).await.unwrap());

    let previous = setup.take_agreement().unwrap();
    let ports_again =
        server_rectangle(&mut mac, &mut viewer, MEDIA, &hex::decode(PORTS).unwrap()).await;
    setup.observe(&ports_again).unwrap();
    assert!(setup.ports_to_bind().is_none());
    setup.observe(&virtual_layout).unwrap();
    assert!(setup.send_offer(&mut viewer).await.unwrap());
    let _next_offer = client_message(&mut mac, 0x1c).await;
    setup.observe(&early).unwrap();
    let current = setup.take_agreement().unwrap();
    assert!(previous.video.receive_master() != current.video.receive_master());
    assert!(previous.audio.send_master() != current.audio.send_master());
}

#[tokio::test]
async fn malformed_media_answer_leaves_no_agreement_and_allows_compatibility_retry() {
    let (mut viewer, mut mac) = record_peers();
    let mut setup = MediaSetup::start(&mut viewer, &COMMANDS).await.unwrap();
    client_message(&mut mac, 0x1d).await;
    client_message(&mut mac, 2).await;
    let ports = server_rectangle(&mut mac, &mut viewer, MEDIA, &hex::decode(PORTS).unwrap()).await;
    setup.observe(&ports).unwrap();
    let display = server_rectangle(&mut mac, &mut viewer, LAYOUT, &layout(true)).await;
    setup.observe(&display).unwrap();
    assert!(setup.send_offer(&mut viewer).await.unwrap());
    let offer = client_message(&mut mac, 0x1c).await;
    let audio_len = usize::from(u16::from_be_bytes([offer[6], offer[7]]));
    let (_, video) = inspect_offer_plist(&offer[124 + audio_len + 92..], 7);
    let reply = server_rectangle(&mut mac, &mut viewer, MEDIA, &answer(AUDIO, b"invalid")).await;
    let error = setup.observe(&reply).unwrap_err();
    if video.windows(2).any(|bytes| bytes == [0x08, 100]) {
        assert!(matches!(error, VncError::AppleHevc(_)));
    } else {
        assert!(matches!(error, VncError::AppleMediaUnavailable(_)));
    }
    assert!(setup.agreement().is_none());
}

#[tokio::test]
async fn high_performance_checks_capabilities_and_keeps_a_refusal_terminal() {
    let (mut viewer, mut mac) = record_peers();
    assert!(matches!(
        MediaSetup::start(&mut viewer, &[0; 16]).await,
        Err(VncError::AppleMediaUnavailable(_))
    ));
    let mut setup = MediaSetup::start(&mut viewer, &COMMANDS).await.unwrap();
    client_message(&mut mac, 0x1d).await;
    client_message(&mut mac, 2).await;
    let refusal = server_rectangle(&mut mac, &mut viewer, MEDIA, &hex::decode(BUSY).unwrap()).await;
    assert!(
        matches!(setup.observe(&refusal), Err(VncError::AppleMediaUnavailable(message)) if message.contains("1/1"))
    );
    let ports = server_rectangle(&mut mac, &mut viewer, MEDIA, &hex::decode(PORTS).unwrap()).await;
    let display = server_rectangle(&mut mac, &mut viewer, LAYOUT, &layout(true)).await;
    setup.observe(&ports).unwrap();
    setup.observe(&display).unwrap();
    assert!(setup.ports_to_bind().is_none());
    assert!(!setup.send_offer(&mut viewer).await.unwrap());
    assert!(setup.agreement().is_none());
}

#[tokio::test]
async fn high_performance_negotiates_889_and_rejects_an_unencrypted_security_offer() {
    use remote_core::{ConnectOptions, SessionEvent, SessionState};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::mpsc,
        time::timeout,
    };
    let mac = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut options = ConnectOptions::vnc("127.0.0.1", mac.local_addr().unwrap().port());
    options.reconnect.enabled = false;
    options.vnc_mut().apple_high_performance = true;
    let (events, mut rx) = mpsc::channel(16);
    let session = vnc_core::Session::spawn("hp-banner".into(), options, events);
    let _stop = session.cancel.clone().drop_guard();
    timeout(std::time::Duration::from_secs(3), async {
        let (mut socket, _) = mac.accept().await.unwrap();
        socket.write_all(b"RFB 003.889\n").await.unwrap();
        let mut reply = [0; 12];
        socket.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"RFB 003.889\n");
        socket.write_all(&[1, 1]).await.unwrap();
        while let Some(event) = rx.recv().await {
            if let SessionEvent::StateChanged(SessionState::Disconnected { reason, .. }) = event {
                assert!(reason.contains("encrypted Apple"), "{reason}");
                assert_eq!(socket.read(&mut reply).await.unwrap(), 0);
                return;
            }
        }
        panic!("no disconnect event");
    })
    .await
    .unwrap();
}

async fn version_exchange(
    socket: &mut tokio::net::TcpStream,
    banner: &[u8; 12],
    expected: &[u8; 12],
) {
    socket.write_all(banner).await.unwrap();
    let mut reply = [0; 12];
    socket.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, expected);
}

#[tokio::test]
async fn auto_displays_a_standard_frame_on_plain_vnc_and_after_apple_fallback() {
    use remote_core::{ConnectOptions, ProtocolEvent, SessionEvent, VncScreenMode};
    use tokio::{net::TcpListener, sync::mpsc, time::timeout};

    for apple in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut options = ConnectOptions::vnc("127.0.0.1", listener.local_addr().unwrap().port());
        options.vnc_mut().auto_screen_mode = true;
        options.reconnect.enabled = false;
        let (events, mut rx) = mpsc::channel(32);
        let session = vnc_core::Session::spawn("auto-frame".into(), options, events);
        let _stop = session.cancel.clone().drop_guard();
        timeout(Duration::from_secs(3), async {
            let banner = if apple {
                b"RFB 003.889\n"
            } else {
                b"RFB 003.008\n"
            };
            if apple {
                let (mut probe, _) = listener.accept().await.unwrap();
                version_exchange(&mut probe, banner, banner).await;
                probe.write_all(&[1, 1]).await.unwrap();
                assert_eq!(probe.read(&mut [0]).await.unwrap(), 0);
            }
            let (mut socket, _) = listener.accept().await.unwrap();
            version_exchange(&mut socket, banner, b"RFB 003.008\n").await;
            socket.write_all(&[1, 1]).await.unwrap();
            assert_eq!(socket.read_u8().await.unwrap(), 1);
            socket.write_u32(0).await.unwrap();
            assert_eq!(socket.read_u8().await.unwrap(), 1);
            socket.write_all(&[0, 1, 0, 1]).await.unwrap();
            socket
                .write_all(&vnc_core::proto::messages::encode_pixel_format(
                    &PixelFormat::bgra8888(),
                ))
                .await
                .unwrap();
            socket.write_u32(0).await.unwrap();
            let mut format = [0; 20];
            socket.read_exact(&mut format).await.unwrap();
            let pixel_bytes = usize::from(format[4]) / 8;
            let mut raw = vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0];
            raw.resize(raw.len() + pixel_bytes, 0xff);
            socket.write_all(&raw).await.unwrap();
            let mut reason = None;
            while let Some(event) = rx.recv().await {
                match event {
                    SessionEvent::Protocol(ProtocolEvent::VncScreenMode(
                        VncScreenMode::Standard { reason: selected },
                    )) => reason = selected,
                    SessionEvent::FramebufferUpdate { rects, .. } => {
                        assert_eq!(rects[0].rect, Rect::new(0, 0, 1, 1));
                        assert!(reason.unwrap().contains(if apple {
                            "login"
                        } else {
                            "advertise"
                        }));
                        return;
                    }
                    SessionEvent::Error(message) => panic!("{message}"),
                    _ => {}
                }
            }
            panic!("session ended before the standard frame");
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn auto_preserves_security_across_fallback_and_stops_on_a_refusal() {
    use remote_core::{ConnectOptions, SessionEvent, SessionState};
    use tokio::{net::TcpListener, sync::mpsc, time::timeout};

    for refused in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut options = ConnectOptions::vnc("127.0.0.1", listener.local_addr().unwrap().port());
        options.vnc_mut().auto_screen_mode = true;
        options.reconnect.enabled = false;
        let (events, mut rx) = mpsc::channel(32);
        let session = vnc_core::Session::spawn("auto-security".into(), options, events);
        let _stop = session.cancel.clone().drop_guard();
        timeout(Duration::from_secs(3), async {
            let (mut probe, _) = listener.accept().await.unwrap();
            version_exchange(&mut probe, b"RFB 003.889\n", b"RFB 003.889\n").await;
            if refused {
                // A zero-length security offer carries an explicit server refusal.
                probe
                    .write_all(&[0, 0, 0, 0, 4, b'd', b'e', b'n', b'y'])
                    .await
                    .unwrap();
            } else {
                // The native offer negotiated password auth. On the second
                // connection the peer offers only None.
                probe.write_all(&[1, 2]).await.unwrap();
                assert_eq!(probe.read(&mut [0]).await.unwrap(), 0);
                let (mut standard, _) = listener.accept().await.unwrap();
                version_exchange(&mut standard, b"RFB 003.889\n", b"RFB 003.008\n").await;
                standard.write_all(&[1, 1]).await.unwrap();
                assert_eq!(standard.read(&mut [0]).await.unwrap(), 0);
            }
            while let Some(event) = rx.recv().await {
                if let SessionEvent::StateChanged(SessionState::Disconnected { reason, .. }) = event
                {
                    assert!(
                        reason.contains(if refused {
                            "password"
                        } else {
                            "authentication method"
                        }),
                        "{reason}"
                    );
                    return;
                }
            }
            panic!("missing terminal state");
        })
        .await
        .unwrap();
    }
}

#[test]
fn apple_889_pointer_uses_backing_pixels_and_native_button_order() {
    use vnc_core::apple::wire::pointer_event_889;
    for (mask, wire) in [(0, 0), (1, 1), (2, 4), (4, 2), (5, 3), (6, 6)] {
        assert_eq!(pointer_event_889(1280, 720, mask), [5, wire, 5, 0, 2, 208]);
    }
}

#[tokio::test]
async fn apple_display_info_is_bounded_and_leaves_the_following_rect_intact() {
    let pf = PixelFormat::bgra8888();
    let mut decoder = DecoderState::new(pf);
    let at = Rect::new(73, 85, 0, 0);
    let mut body = [0; 39];
    body[9] = 1;
    body[38] = 82;
    let mut source = &body[..];
    assert!(matches!(
        read_pseudo_rect(&mut source, at, 0x44d, &pf, &mut decoder)
            .await
            .unwrap(),
        PseudoRect::AppleIgnored
    ));
    assert!(matches!(
        read_pseudo_rect(&mut source, at, 0x44c, &pf, &mut decoder)
            .await
            .unwrap(),
        PseudoRect::CursorPosition(73, 85)
    ));
    assert_eq!(source, &[82]);
    body[9] = 26;
    assert!(
        read_pseudo_rect(&mut &body[..], at, 0x44d, &pf, &mut decoder)
            .await
            .is_err()
    );
}

#[test]
fn avconference_answers_confirm_the_offered_codec_and_tile_layout() {
    use vnc_core::apple::media::VideoProfile::{AvcPicture, HevcStrips};
    let size = (3840, 2160);
    HevcStrips.confirm_answer(AUDIO, HEVC, size).unwrap();
    AvcPicture.confirm_answer(AUDIO, AVC, size).unwrap();
    assert!(matches!(
        HevcStrips.confirm_answer(AUDIO, AVC, size),
        Err(VncError::AppleHevc(_))
    ));
    assert!(matches!(
        AvcPicture.confirm_answer(AUDIO, HEVC, size),
        Err(VncError::AppleMediaUnavailable(_))
    ));
    let cn = include_bytes!("fixtures/apple-avconference-comfort-noise.bplist");
    assert!(matches!(
        AvcPicture.confirm_answer(cn, AVC, size),
        Err(VncError::AppleMediaUnavailable(_))
    ));
}

fn wrapped_answer(message: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
    encoder.write_all(message).unwrap();
    let mut dict = plist::Dictionary::new();
    dict.insert(
        "avcMediaStreamNegotiatorMediaBlob".into(),
        plist::Value::Data(encoder.finish().unwrap()),
    );
    dict.insert(
        "additionalMetadata".into(),
        plist::Value::Array(vec![plist::Value::Boolean(true)]),
    );
    let mut bytes = vec![];
    plist::Value::Dictionary(dict)
        .to_writer_binary(&mut bytes)
        .unwrap();
    bytes
}

#[test]
fn avconference_bounds_and_validates_the_returned_settings() {
    use vnc_core::apple::media::VideoProfile::AvcPicture;
    let size = (1920, 1080);
    let codec = [26, 2, 8, 123];
    let check = |extra: &[u8]| {
        let mut message = vec![42, (codec.len() + extra.len()) as u8];
        message.extend(codec);
        message.extend(extra);
        AvcPicture.confirm_answer(AUDIO, &wrapped_answer(&message), size)
    };
    check(&[32, 128, 15, 40, 184, 8, 48, 1, 80, 2]).unwrap();
    for extra in [&[48, 4][..], &[32, 128, 16], &[40, 0]] {
        assert!(matches!(
            check(extra),
            Err(VncError::AppleMediaUnavailable(_))
        ));
    }
    for extra in [
        &[48, 1, 48, 1][..],
        &[32, 128],
        &[82, 5, 0],
        &[0],
        &[255; 10],
    ] {
        assert!(matches!(check(extra), Err(VncError::Protocol(_))));
    }
    for bytes in [
        &[][..],
        &AVC[..AVC.len() - 10],
        &wrapped_answer(&vec![0; 65537]),
    ] {
        assert!(matches!(
            AvcPicture.confirm_answer(AUDIO, bytes, size),
            Err(VncError::Protocol(_))
        ));
    }
}
