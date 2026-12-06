use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use remote_core::{
    credentials::CredentialKind, options::Connector, ClientCommand, ConnectOptions, QualityPreset,
    Rect, SessionEvent, SessionHandle, SessionState,
};
use remote_input::{Button, Input, Modifiers};
use remote_video_render::SoftwareDesktop;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    sync::mpsc,
};
use vnc_core::{
    proto::messages::encode_pixel_format,
    types::{encoding, PixelFormat},
    VncDriver,
};
use vnc_transport::{BoxedStream, ConnectFuture, StreamConnector};

#[test]
fn apple_zrle_probe_omits_zlib_and_keeps_raw_fallback() {
    let mut standard = vnc_core::apple::opening_messages(1920, 1080, false);
    let alternate = vnc_core::apple::opening_messages_with_encoding(
        1920,
        1080,
        false,
        remote_core::AppleEncodingPreference::ZrleWithoutZlib,
    );
    assert_eq!(&standard[0][4..12], &[0, 0, 0, 6, 0, 0, 0, 16]);
    let count = u16::from_be_bytes(standard[0][2..4].try_into().unwrap());
    standard[0][2..4].copy_from_slice(&(count - 1).to_be_bytes());
    standard[0].drain(4..8);
    assert_eq!(alternate, standard);
}

struct FixtureTransport(Mutex<Option<DuplexStream>>);

impl StreamConnector for FixtureTransport {
    fn connect(&self, _: &str, _: u16, _: Duration) -> ConnectFuture<'_> {
        Box::pin(async {
            let stream = self.0.lock().unwrap().take().expect("single connection");
            Ok(Box::pin(stream) as BoxedStream)
        })
    }
}

#[tokio::test]
async fn a_vnc_peer_can_send_raw_and_copy_rect_when_h264_is_advertised() {
    let (session, mut events, mut server) = fixture_session(QualityPreset::Medium);

    tokio::time::timeout(Duration::from_secs(5), async {
        let serve = async {
            let encodings = handshake(&mut server, (2, 1)).await;
            assert!(encodings.contains(&encoding::OPEN_H264));
            assert!(encodings.contains(&encoding::RAW));
            assert!(encodings.contains(&encoding::COPY_RECT));

            server
                .write_all(&[
                    0, 0, 0, 2, // FramebufferUpdate, two rectangles
                    0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, // Raw at (0, 0)
                    3, 2, 1, 0, // BGRX
                    0, 1, 0, 0, 0, 1, 0, 1, 0, 0, 0, 1, // CopyRect to (1, 0)
                    0, 0, 0, 0, // source (0, 0)
                ])
                .await
                .unwrap();
        };
        let consume = async {
            let mut desktop = SoftwareDesktop::new(true);
            let mut standard_tunnel = false;
            loop {
                match events.recv().await.expect("framebuffer update") {
                    SessionEvent::Protocol(remote_core::ProtocolEvent::VncScreenMode(
                        remote_core::VncScreenMode::Standard { reason: Some(why) },
                    )) => standard_tunnel = why.contains("tunnel"),
                    SessionEvent::DesktopResize { width, height } => {
                        desktop.resize(width, height).unwrap();
                    }
                    SessionEvent::FramebufferUpdate { rects, .. } => {
                        let update = desktop.apply(&rects);
                        assert!(standard_tunnel);
                        assert!(update.changed);
                        assert!(!update.h264_painted);
                        assert!(!update.h264_disabled);
                        assert_eq!(
                            desktop.framebuffer().as_rgba(),
                            [1, 2, 3, 255, 1, 2, 3, 255]
                        );
                        break;
                    }
                    SessionEvent::Error(message) => panic!("VNC error: {message}"),
                    _ => {}
                }
            }
        };
        tokio::join!(serve, consume);
    })
    .await
    .expect("mock VNC session timed out");
    session.shutdown();
}

#[tokio::test]
async fn resize_inside_an_update_discards_rectangles_for_the_previous_desktop() {
    let (session, mut events, mut server) = fixture_session(QualityPreset::High);
    tokio::time::timeout(Duration::from_secs(5), async {
        let serve = async {
            handshake(&mut server, (2, 1)).await;
            server.write_all(&[0, 0, 0, 3]).await.unwrap();
            write_rect(&mut server, Rect::new(0, 0, 1, 1), encoding::RAW).await;
            server.write_all(&[7, 5, 3, 0]).await.unwrap();
            write_rect(
                &mut server,
                Rect::new(0, 0, 4, 1),
                encoding::PSEUDO_DESKTOP_SIZE,
            )
            .await;
            write_rect(&mut server, Rect::new(3, 0, 1, 1), encoding::RAW).await;
            server.write_all(&[2, 4, 6, 0]).await.unwrap();
        };
        let consume = async {
            let mut size = (0, 0);
            loop {
                match events.recv().await.expect("resized framebuffer") {
                    SessionEvent::DesktopResize { width, height } => size = (width, height),
                    SessionEvent::FramebufferUpdate { rects, damage } => {
                        assert_eq!(size, (4, 1));
                        assert_eq!(damage, Rect::new(3, 0, 1, 1));
                        assert_eq!(rects.len(), 1);
                        assert_eq!(rects[0].rect, damage);
                        break;
                    }
                    SessionEvent::Error(message) => panic!("VNC error: {message}"),
                    _ => {}
                }
            }
        };
        tokio::join!(serve, consume);
    })
    .await
    .expect("mock VNC resize timed out");
    session.shutdown();
}

#[tokio::test]
async fn adaptive_copy_tiles_reach_the_framebuffer_in_wire_order() {
    use super::vnc_apple_codecs_contract::{mvs_full, mvs_tables, wire_body};

    let (session, mut events, mut server) = fixture_session(QualityPreset::High);
    tokio::time::timeout(Duration::from_secs(5), async {
        let serve = async {
            let encodings = handshake(&mut server, (13, 8)).await;
            assert!(!encodings.contains(&encoding::APPLE_MVS));
            assert!(!encodings.contains(&encoding::APPLE_THOUSANDS));
            server.write_all(&[0, 0, 0, 3]).await.unwrap();
            write_rect(&mut server, Rect::new(0, 0, 0, 0), encoding::APPLE_MVS).await;
            server.write_all(&wire_body(&mvs_tables())).await.unwrap();
            write_rect(&mut server, Rect::new(0, 0, 13, 8), encoding::APPLE_MVS).await;
            // White tile followed by a copy to its right, clipped to 5 pixels.
            server
                .write_all(&wire_body(&mvs_full("0000 0010", "")))
                .await
                .unwrap();
            write_rect(&mut server, Rect::new(12, 0, 1, 1), encoding::RAW).await;
            server.write_all(&[7, 5, 3, 0]).await.unwrap();
        };
        let consume = async {
            let mut desktop = SoftwareDesktop::new(true);
            loop {
                match events.recv().await.expect("framebuffer update") {
                    SessionEvent::DesktopResize { width, height } => {
                        desktop.resize(width, height).unwrap()
                    }
                    SessionEvent::FramebufferUpdate { rects, .. } => {
                        assert_eq!(rects.len(), 3, "tables do not paint pixels");
                        assert!(desktop.apply(&rects).changed);
                        let mut expected = vec![255; 13 * 8 * 4];
                        expected[48..52].copy_from_slice(&[3, 5, 7, 255]);
                        assert_eq!(desktop.framebuffer().as_rgba(), expected);
                        break;
                    }
                    SessionEvent::Error(message) => panic!("VNC error: {message}"),
                    _ => {}
                }
            }
        };
        tokio::join!(serve, consume);
    })
    .await
    .expect("mock VNC session timed out");
    session.shutdown();
}

fn fixture_session(
    quality: QualityPreset,
) -> (SessionHandle, mpsc::Receiver<SessionEvent>, DuplexStream) {
    let (client, server) = tokio::io::duplex(8192);
    let mut options = ConnectOptions::vnc("fixture", 5900);
    options.connector = Some(Connector(Arc::new(FixtureTransport(Mutex::new(Some(
        client,
    ))))));
    options.vnc_mut().auto_screen_mode = true;
    options.quality = quality;
    options.view_only = true;
    options.reconnect.enabled = false;
    let (session, events) =
        remote_session::start_session(&VncDriver, "fixture".into(), options).unwrap();

    (session, events, server)
}

async fn handshake(server: &mut DuplexStream, size: (u16, u16)) -> Vec<i32> {
    negotiate_security(server, 1).await;
    finish_handshake(server, size).await
}

async fn negotiate_security(server: &mut DuplexStream, security_type: u8) {
    let version = b"RFB 003.008
";
    server.write_all(version).await.unwrap();
    let mut selected_version = [0; 12];
    server.read_exact(&mut selected_version).await.unwrap();
    assert_eq!(&selected_version, version);
    server.write_all(&[1, security_type]).await.unwrap();
    assert_eq!(server.read_u8().await.unwrap(), security_type);
}

async fn finish_handshake(server: &mut DuplexStream, (width, height): (u16, u16)) -> Vec<i32> {
    server.write_u32(0).await.unwrap();
    assert_eq!(server.read_u8().await.unwrap(), 1);
    server.write_u16(width).await.unwrap();
    server.write_u16(height).await.unwrap();
    let pixel_format = encode_pixel_format(&PixelFormat::bgra8888());
    server.write_all(&pixel_format).await.unwrap();
    server.write_u32(7).await.unwrap();
    server.write_all(b"fixture").await.unwrap();

    let mut set_pixel_format = [0; 20];
    server.read_exact(&mut set_pixel_format).await.unwrap();
    assert_eq!(set_pixel_format[0], 0);
    assert_eq!(&set_pixel_format[4..17], &pixel_format[..13]);
    assert_eq!(server.read_u8().await.unwrap(), 2);
    let encodings = read_encodings(server).await;
    assert_eq!(server.read_u8().await.unwrap(), 3);
    check_full_request(server, (width, height)).await;
    encodings
}

async fn read_encodings(server: &mut DuplexStream) -> Vec<i32> {
    server.read_u8().await.unwrap();
    let count = server.read_u16().await.unwrap();
    let mut encodings = Vec::new();
    for _ in 0..count {
        encodings.push(server.read_i32().await.unwrap());
    }
    encodings
}

async fn check_full_request(server: &mut DuplexStream, (width, height): (u16, u16)) {
    assert_eq!(server.read_u8().await.unwrap(), 0);
    assert_eq!(server.read_u32().await.unwrap(), 0);
    assert_eq!(server.read_u16().await.unwrap(), width);
    assert_eq!(server.read_u16().await.unwrap(), height);
}

#[tokio::test]
async fn focused_input_reaches_vnc_and_release_clears_the_remote_drag_and_keys() {
    let (session, mut events, mut server) = fixture_session(QualityPreset::High);
    tokio::time::timeout(Duration::from_secs(5), async {
        let serve = async {
            assert!(!handshake(&mut server, (2, 1))
                .await
                .contains(&encoding::OPEN_H264));
            for expected in [
                [5, 0, 0, 1, 0, 0].as_slice(),   // move to (1, 0)
                &[5, 1, 0, 1, 0, 0],             // left press
                &[4, 1, 0, 0, 0, 0, 0xff, 0xe3], // Control_L
                &[4, 1, 0, 0, 1, 0, 4, 0x16],    // Cyrillic capital Zhe
                &[5, 9, 0, 1, 0, 0],             // wheel up while dragging
                &[5, 1, 0, 1, 0, 0],             // clear wheel bit
                &[5, 0, 0, 1, 0, 0],             // release on focus loss
            ] {
                assert_eq!(next_input(&mut server).await, expected);
            }
            let mut releases = [next_input(&mut server).await, next_input(&mut server).await];
            releases.sort_unstable();
            assert_eq!(
                releases,
                [
                    vec![4, 0, 0, 0, 0, 0, 0xff, 0xe3],
                    vec![4, 0, 0, 0, 1, 0, 4, 0x16],
                ]
            );
        };
        let send = async {
            while !matches!(
                events.recv().await.unwrap(),
                SessionEvent::StateChanged(SessionState::Connected)
            ) {}
            let mut input = Input::new(session.clone());
            input.move_pointer((0, 0)).unwrap();
            input.enable().unwrap();
            input.move_pointer((1, 0)).unwrap();
            input.button(Button::Left, true, Some((1, 0))).unwrap();
            input
                .modifiers(Modifiers {
                    control: true,
                    ..Modifiers::default()
                })
                .unwrap();
            input.key("z", char::from_u32(0x416), true).unwrap();
            input.wheel((1, 0), 0., 1.).unwrap();
            input.release().unwrap();
            input.key("a", Some('a'), true).unwrap();
        };
        tokio::join!(serve, send);
    })
    .await
    .expect("mock VNC input session timed out");
    session.shutdown();
}

async fn next_input(server: &mut DuplexStream) -> Vec<u8> {
    loop {
        let kind = server.read_u8().await.unwrap();
        let size = match kind {
            3 => 10,
            4 => 8,
            5 => 6,
            _ => panic!("unexpected client message {kind}"),
        };
        let mut bytes = vec![kind; size];
        server.read_exact(&mut bytes[1..]).await.unwrap();
        if kind != 3 {
            return bytes;
        }
    }
}

#[tokio::test]
async fn password_protected_vnc_paints_h264_then_recovers_on_the_same_connection() {
    let (session, mut events, mut server) = fixture_session(QualityPreset::Medium);
    let size = (64, 18);
    tokio::time::timeout(Duration::from_secs(5), async {
        let serve = async {
            negotiate_security(&mut server, 2).await;
            // Known VNC Auth test vector for the fixture password "password".
            server
                .write_all(&0x00112233445566778899aabbccddeeff_u128.to_be_bytes())
                .await
                .unwrap();
            assert_eq!(
                server.read_u128().await.unwrap(),
                0xb7b9c87777661a7a2299733209bfdfce
            );
            assert!(finish_handshake(&mut server, size)
                .await
                .contains(&encoding::OPEN_H264));
            server.write_all(&[0, 0, 0, 2]).await.unwrap();
            write_h264(
                &mut server,
                Rect::new(0, 0, 32, 18),
                crate::h264_fixture::red(),
            )
            .await;
            write_rect(&mut server, Rect::new(32, 0, 32, 18), encoding::COPY_RECT).await;
            server.write_u32(0).await.unwrap();

            // A correctly encoded picture declared for a smaller destination.
            server.write_all(&[0, 0, 0, 2]).await.unwrap();
            write_h264(
                &mut server,
                Rect::new(0, 0, 16, 18),
                crate::h264_fixture::red(),
            )
            .await;
            write_rect(&mut server, Rect::new(63, 17, 1, 1), encoding::RAW).await;
            server.write_all(&[3, 2, 1, 0]).await.unwrap();

            let mut changed_encodings = false;
            loop {
                match server.read_u8().await.unwrap() {
                    2 => {
                        let encodings = read_encodings(&mut server).await;
                        assert!(!encodings.contains(&encoding::OPEN_H264));
                        assert!(encodings.contains(&encoding::RAW));
                        changed_encodings = true;
                    }
                    3 if changed_encodings => {
                        check_full_request(&mut server, size).await;
                        break;
                    }
                    3 => {
                        server.read_exact(&mut [0; 9]).await.unwrap();
                    }
                    kind => panic!("unexpected client message {kind}"),
                }
            }

            server.write_all(&[0, 0, 0, 1]).await.unwrap();
            write_rect(&mut server, Rect::new(0, 0, size.0, size.1), encoding::RAW).await;
            server
                .write_all(&[0, 255, 0, 0].repeat(64 * 18))
                .await
                .unwrap();
        };
        let consume = async {
            let mut desktop = SoftwareDesktop::new(true);
            let mut update_number = 0;
            let mut prompted = false;
            loop {
                match events.recv().await.expect("framebuffer update") {
                    SessionEvent::DesktopResize { width, height } => {
                        desktop.resize(width, height).unwrap()
                    }
                    SessionEvent::CredentialsRequired(request) => {
                        assert!(!prompted);
                        assert_eq!(request.kind, CredentialKind::PasswordOnly);
                        prompted = true;
                        session
                            .send(ClientCommand::ProvideCredentials {
                                username: None,
                                password: "password".into(),
                                save: false,
                            })
                            .await
                            .unwrap();
                    }
                    SessionEvent::FramebufferUpdate { rects, .. } if !rects.is_empty() => {
                        assert!(prompted);
                        let update = desktop.apply(&rects);
                        assert!(update.changed);
                        let pixels = desktop.framebuffer().as_rgba();
                        update_number += 1;
                        match update_number {
                            1 => {
                                assert!(update.h264_painted);
                                assert!(!update.h264_disabled);
                                assert!(pixels
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .all(|p| p[0] > 200 && p[2] < 30));
                            }
                            2 => {
                                assert!(!update.h264_painted);
                                assert!(update.h264_disabled);
                                assert_eq!(&pixels[pixels.len() - 4..], &[1, 2, 3, 255]);
                                remote_session::recover_vnc_framebuffer(&session)
                                    .await
                                    .unwrap();
                            }
                            3 => {
                                assert!(!update.h264_disabled);
                                assert!(pixels
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .all(|p| *p == [0, 255, 0, 255]));
                                break;
                            }
                            _ => unreachable!(),
                        }
                    }
                    SessionEvent::Error(message) => panic!("VNC error: {message}"),
                    _ => {}
                }
            }
        };
        tokio::join!(serve, consume);
    })
    .await
    .expect("mock H.264 VNC session timed out");
    session.shutdown();
}

async fn write_rect(server: &mut DuplexStream, rect: Rect, encoding: i32) {
    server.write_u16(rect.x).await.unwrap();
    server.write_u16(rect.y).await.unwrap();
    server.write_u16(rect.width).await.unwrap();
    server.write_u16(rect.height).await.unwrap();
    server.write_i32(encoding).await.unwrap();
}

async fn write_h264(server: &mut DuplexStream, rect: Rect, data: &[u8]) {
    write_rect(server, rect, encoding::OPEN_H264).await;
    server.write_u32(data.len() as u32).await.unwrap();
    server.write_u32(0).await.unwrap();
    server.write_all(data).await.unwrap();
}

#[tokio::test]
async fn vnc_metrics_separate_payload_wait_from_active_rectangle_processing() {
    let (session, mut events, mut server) = fixture_session(QualityPreset::Medium);
    tokio::time::timeout(Duration::from_secs(5), async {
        let serve = async {
            handshake(&mut server, (2, 1)).await;
            server.write_all(&[0, 0, 0, 1]).await.unwrap();
            write_rect(&mut server, Rect::new(0, 0, 2, 1), encoding::RAW).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            server.write_all(&[3, 2, 1, 0, 3, 2, 1, 0]).await.unwrap();
        };
        let consume = async {
            loop {
                if let SessionEvent::Stats(stats) = events.recv().await.expect("stats tick") {
                    let Some(timing) = stats.rfb_rect_timing else {
                        continue;
                    };
                    assert!(stats.fps > 0.0);
                    assert!(stats.rfb_mvs_decode.is_none());
                    let negotiation = stats.rfb_negotiation.expect("negotiated RFB session");
                    assert_eq!(negotiation.security_type, 1);
                    assert!(!negotiation.apple_record_layer);
                    assert!(matches!(
                        negotiation.updates,
                        remote_core::RfbUpdateMode::IncrementalRequests
                    ));
                    assert!(timing.wait_ms >= 50.0, "{timing:?}");
                    let update = stats.rfb_longest_update.expect("measured RFB update");
                    assert_eq!(update.rectangles, 1);
                    assert_eq!(update.damage, Rect::new(0, 0, 2, 1));
                    assert_eq!(update.before_header_ms, None);
                    assert!(update.after_header_ms >= 50.0, "{update:?}");
                    assert!(timing.wait_ms > timing.active_ms, "{timing:?}");
                    break;
                }
            }
        };
        tokio::join!(serve, consume);
    })
    .await
    .expect("mock VNC metrics timed out");
    session.shutdown();
}

#[tokio::test]
async fn vnc_metrics_report_mvs_decode_without_payload_wait() {
    use super::vnc_apple_codecs_contract::{mvs_full, mvs_tables, wire_body};

    let (session, mut events, mut server) = fixture_session(QualityPreset::High);
    tokio::time::timeout(Duration::from_secs(5), async {
        let serve = async {
            handshake(&mut server, (8, 8)).await;
            server.write_all(&[0, 0, 0, 2]).await.unwrap();
            write_rect(&mut server, Rect::new(0, 0, 0, 0), encoding::APPLE_MVS).await;
            server.write_all(&wire_body(&mvs_tables())).await.unwrap();
            write_rect(&mut server, Rect::new(0, 0, 8, 8), encoding::APPLE_MVS).await;
            let body = wire_body(&mvs_full("1010", "000 00 00 11100000 0010"));
            server.write_all(&body[..4]).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            server.write_all(&body[4..]).await.unwrap();
        };
        let consume = async {
            let mut saw_mvs = false;
            loop {
                match events.recv().await.expect("stats tick") {
                    SessionEvent::Stats(stats) => match stats.rfb_mvs_decode {
                        Some(decode) => {
                            assert_eq!(decode.rectangles, 2);
                            assert!(decode.total_ms >= decode.max_ms);
                            assert!(decode.max_ms >= 0.0);
                            let rect_timing = stats.rfb_rect_timing.expect("rectangle timing");
                            assert!(rect_timing.wait_ms >= 30.0, "{rect_timing:?}");
                            assert!(stats.decode_ms >= decode.total_ms + 60.0);
                            saw_mvs = true;
                        }
                        None if saw_mvs => break,
                        None => {}
                    },
                    SessionEvent::Error(message) => panic!("VNC error: {message}"),
                    _ => {}
                }
            }
        };
        tokio::join!(serve, consume);
    })
    .await
    .expect("mock MVS metrics timed out");
    session.shutdown();
}

#[tokio::test]
async fn vnc_applies_input_and_view_only_in_order_during_a_stalled_rectangle() {
    let (session, mut events, mut server) = fixture_session(QualityPreset::High);
    let (stalled, during_read) = tokio::sync::oneshot::channel();
    tokio::time::timeout(Duration::from_secs(5), async {
        let serve = async {
            handshake(&mut server, (2, 1)).await;
            assert_eq!(next_input(&mut server).await, [5, 0, 0, 0, 0, 0]);

            server.write_all(&[0, 0, 0, 1]).await.unwrap();
            write_rect(&mut server, Rect::new(0, 0, 2, 1), encoding::RAW).await;
            server.write_all(&[0; 8]).await.unwrap();
            assert_eq!(server.read_u8().await.unwrap(), 3);
            server.read_exact(&mut [0; 9]).await.unwrap();

            server.write_all(&[0, 0, 0, 1]).await.unwrap();
            write_rect(&mut server, Rect::new(0, 0, 2, 1), encoding::RAW).await;
            server.write_all(&[3, 2, 1, 0]).await.unwrap();
            // The driver pipelines its next request after reading this update's
            // header. The remainder of the announced Raw rectangle stays withheld.
            assert_eq!(server.read_u8().await.unwrap(), 3);
            server.read_exact(&mut [0; 9]).await.unwrap();
            stalled.send(()).unwrap();
            assert_eq!(next_input(&mut server).await, [5, 1, 0, 1, 0, 0]);
            assert_eq!(next_input(&mut server).await, [5, 0, 0, 1, 0, 0]);
            assert_eq!(next_input(&mut server).await, [5, 0, 0, 0, 0, 0]);
            server.write_all(&[6, 5, 4, 0]).await.unwrap();
        };
        let consume = async {
            while !matches!(
                events.recv().await.unwrap(),
                SessionEvent::StateChanged(SessionState::Connected)
            ) {}
            let mut input = Input::new(session.clone());
            input.enable().unwrap();
            input.move_pointer((0, 0)).unwrap();
            during_read.await.unwrap();
            input.button(Button::Left, true, Some((1, 0))).unwrap();
            session.try_send(ClientCommand::SetViewOnly(true)).unwrap();
            session
                .try_send(ClientCommand::Pointer {
                    x: 0,
                    y: 0,
                    button_mask: 1,
                })
                .unwrap();
            session.try_send(ClientCommand::SetViewOnly(false)).unwrap();
            session
                .try_send(ClientCommand::Pointer {
                    x: 0,
                    y: 0,
                    button_mask: 0,
                })
                .unwrap();

            let mut desktop = SoftwareDesktop::new(false);
            desktop.resize(2, 1).unwrap();
            for _ in 0..2 {
                loop {
                    if let SessionEvent::FramebufferUpdate { rects, .. } =
                        events.recv().await.unwrap()
                    {
                        assert!(desktop.apply(&rects).changed);
                        break;
                    }
                }
            }
            assert_eq!(
                desktop.framebuffer().as_rgba(),
                [1, 2, 3, 255, 4, 5, 6, 255]
            );
        };
        tokio::join!(serve, consume);
    })
    .await
    .expect("pointer input was blocked by the unfinished rectangle");
    session.shutdown();
}
