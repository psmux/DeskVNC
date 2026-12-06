use remote_media_transport::SrtpReceiver;
use remote_video_decode::H264Error;
use remote_video_render::SoftwareDesktop;
use vnc_core::apple::media::{AppleH264Stream, AppleH264StreamError, MediaReply};
use vnc_core::apple::wire::read_u16_prefixed;

use crate::remote_media_transport_contract::{master, SSRC};

#[test]
fn apple_video_rate_report_echoes_arrivals_and_tracks_queue_growth() {
    use std::time::Duration;
    use vnc_core::apple::media::AppleRateFeedback;
    let mut feedback = AppleRateFeedback::default();
    let ms = Duration::from_millis;
    assert!(feedback.report(SSRC, ms(0)).is_none());
    feedback.received(0xffff_f000, ms(0));
    feedback.received(0xffff_f000, ms(10));
    // 24000 ticks later, the sender clock wrapped and the packets arrived 100ms late.
    feedback.received(0x4dc0, ms(1100));
    feedback.received(0x4dc0, ms(1110));
    feedback.received(0xffff_f000, ms(1115));
    let packet = feedback.report(SSRC, ms(1125)).unwrap();
    assert_eq!(&packet[..4], &[0x80, 204, 0, 7]);
    assert_eq!(&packet[4..8], &SSRC.to_be_bytes());
    assert_eq!(&packet[8..16], b"RCTL\x85\0\0\x04");
    assert_eq!(&packet[16..22], &[0, 0x4d, 0, 0, 0, 0]);
    assert_eq!(&packet[22..32], &[0, 15, 4, 128, 0, 81, 0, 5, 0xea, 0x60]);
    let mut sender = remote_media_transport::SrtcpSender::new(&master(), SSRC);
    let mut protected = sender.seal(&packet).unwrap();
    let mut receiver = remote_media_transport::SrtcpReceiver::new(&master(), SSRC);
    assert_eq!(receiver.open(&mut protected).unwrap(), &packet);
}

#[tokio::test]
async fn apple_media_replies_frame_the_ports_answer_and_refusal() {
    let ports = hex::decode(concat!(
        "0001000300000000",
        "170c00000001",
        "170d00000001",
        "000000000000",
        "00000000000000000000"
    ))
    .unwrap();
    let answer = hex::decode("000200030000000000020003000000000000aabbccddee").unwrap();
    let unavailable = hex::decode("00030003000000000000000100000001").unwrap();
    let framed: Vec<u8> = [&ports, &answer, &unavailable]
        .into_iter()
        .flat_map(|message| {
            (message.len() as u16)
                .to_be_bytes()
                .into_iter()
                .chain(message.iter().copied())
        })
        .collect();
    let mut reader = framed.as_slice();

    let message = read_u16_prefixed(&mut reader, "media stream")
        .await
        .unwrap();
    let MediaReply::Ports {
        audio,
        video,
        second_video,
    } = MediaReply::parse(&message).unwrap()
    else {
        panic!("expected a port announcement")
    };
    assert_eq!((audio.get(), video.get(), second_video), (5900, 5901, None));

    let message = read_u16_prefixed(&mut reader, "media stream")
        .await
        .unwrap();
    assert_eq!(
        MediaReply::parse(&message).unwrap(),
        MediaReply::Answer {
            audio: &[0xaa, 0xbb],
            video: &[0xcc, 0xdd, 0xee],
            second_video: None,
        }
    );
    let message = read_u16_prefixed(&mut reader, "media stream")
        .await
        .unwrap();
    assert_eq!(
        MediaReply::parse(&message).unwrap(),
        MediaReply::Rejected {
            kind: 1,
            subcode: 1
        }
    );
    assert!(reader.is_empty());

    let mut invalid_ports = ports;
    invalid_ports[8..10].fill(0);
    assert!(MediaReply::parse(&invalid_ports).is_err());
    assert!(MediaReply::parse(&answer[..answer.len() - 1]).is_err());
    assert!(MediaReply::parse(&unavailable[..15]).is_err());
}

// Synthetic Apple type-18 configuration, FU-A IDR, and a single-NAL P
// picture, based on the red/blue codec fixture. Each datagram is independently
// protected as in the RFC 6188 known-answer tests and prefixed by a u16 length.
fn datagrams() -> impl Iterator<Item = Vec<u8>> {
    let mut bytes = include_bytes!("fixtures/apple-hp-single-display.srtp").as_slice();
    std::iter::from_fn(move || {
        if bytes.is_empty() {
            return None;
        }
        let size = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
        let (packet, remaining) = bytes[2..].split_at(size);
        bytes = remaining;
        Some(packet.to_vec())
    })
}

#[tokio::test]
async fn apple_h264_datagrams_reach_the_shared_framebuffer_in_picture_order() {
    use std::time::Duration;
    use tokio::{net::UdpSocket, time::timeout};

    let size = crate::h264_fixture::SIZE;
    let mut secure = SrtpReceiver::new(&master(), SSRC);
    let mut stream = AppleH264Stream::new(size);
    let mut desktop = SoftwareDesktop::new(true);
    desktop.resize(size.0, size.1).unwrap();
    let mock_mac = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let viewer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    viewer
        .connect(mock_mac.local_addr().unwrap())
        .await
        .unwrap();
    let viewer_addr = viewer.local_addr().unwrap();
    let mut received = [0; 1500];
    let mut observed = Vec::new();
    assert!(stream.needs_keyframe());

    for bytes in datagrams().take(8) {
        mock_mac.send_to(&bytes, viewer_addr).await.unwrap();
        let len = timeout(Duration::from_secs(2), viewer.recv(&mut received))
            .await
            .unwrap()
            .unwrap();
        let packet = secure.open(&mut received[..len]).unwrap();
        let index = packet.index;
        if let Some(frame) = stream.push(packet).unwrap() {
            let timestamp = frame.timestamp;
            assert!(desktop.apply(&[frame.into_update()]).h264_painted);
            let pixels = desktop.framebuffer().as_rgba();
            assert_eq!(pixels.len(), usize::from(size.0) * usize::from(size.1) * 4);
            observed.push((index, timestamp, pixels[0] > pixels[2]));
        }
        if index == 105 {
            assert!(stream.needs_keyframe(), "packet 104 was lost");
            assert!(
                stream.take_keyframe_request(false),
                "request repair on the gap"
            );
            assert!(!stream.take_keyframe_request(false), "no duplicate PLI");
            let timing = stream.sample_timing();
            assert_eq!(timing.keyframe_requests, 1);
            assert!(timing.max_keyframe_wait_ms.is_some());
        }
    }
    assert_eq!(
        observed,
        [
            (102, 90_000, true),
            (103, 93_000, false),
            (108, 99_000, true)
        ]
    );
    assert!(!stream.needs_keyframe());
    assert!(!stream.take_keyframe_request(true));
    let timing = stream.sample_timing();
    assert!(timing.max_keyframe_wait_ms.is_some());
    assert!(timing.max_picture_gap_ms.is_some());
    assert_eq!(timing.keyframe_requests, 0);
    assert!(stream.sample_timing().max_keyframe_wait_ms.is_none());
}

#[test]
fn apple_h264_refuses_a_picture_that_disagrees_with_the_display_size() {
    let mut secure = SrtpReceiver::new(&master(), SSRC);
    let mut stream = AppleH264Stream::new((32, 20));
    let mut packets = datagrams();
    for mut bytes in packets.by_ref().take(2) {
        assert!(stream
            .push(secure.open(&mut bytes).unwrap())
            .unwrap()
            .is_none());
    }
    let error = stream
        .push(secure.open(&mut packets.next().unwrap()).unwrap())
        .unwrap_err();
    assert!(matches!(
        error,
        AppleH264StreamError::AccessUnit(H264Error::Geometry)
    ));
    assert!(stream.needs_keyframe());
}

#[test]
fn apple_h264_drops_a_truncated_sample_description_and_its_dependents() {
    let mut secure = SrtpReceiver::new(&master(), SSRC);
    let mut stream = AppleH264Stream::new(crate::h264_fixture::SIZE);
    let mut packets = datagrams();
    for mut bytes in packets.by_ref().take(8) {
        stream.push(secure.open(&mut bytes).unwrap()).unwrap();
    }
    let error = stream
        .push(secure.open(&mut packets.next().unwrap()).unwrap())
        .unwrap_err();
    assert!(matches!(error, AppleH264StreamError::Payload));
    assert!(stream.needs_keyframe());
    assert!(stream
        .push(secure.open(&mut packets.next().unwrap()).unwrap())
        .unwrap()
        .is_none());
}

#[test]
fn a_missing_h264_fragment_discards_the_remaining_tail_until_an_independent_picture() {
    // Drop the first IDR fragment of the fixture. The trailing FU-A still
    // authenticates but cannot be sent to a decoder on its own.
    let mut secure = SrtpReceiver::new(&master(), SSRC);
    let mut stream = AppleH264Stream::new(crate::h264_fixture::SIZE);
    let mut frames = Vec::new();
    for (i, mut bytes) in datagrams().take(8).enumerate() {
        if i == 1 {
            continue;
        }
        let packet = secure.open(&mut bytes).unwrap();
        if let Some(frame) = stream.push(packet).unwrap() {
            frames.push(frame.timestamp);
        }
    }
    assert_eq!(frames, [99_000]);
}

#[test]
fn aggregated_apple_configuration_and_idr_start_the_same_prediction_chain() {
    use remote_media_transport::RtpPacket;
    let size = crate::h264_fixture::SIZE;
    let mut secure = SrtpReceiver::new(&master(), SSRC);
    let payloads: Vec<_> = datagrams()
        .take(4)
        .map(|mut bytes| secure.open(&mut bytes).unwrap().payload.to_vec())
        .collect();
    let mut idr = vec![(payloads[1][0] & 0xe0) | (payloads[1][1] & 31)];
    for fragment in &payloads[1..3] {
        idr.extend_from_slice(&fragment[2..]);
    }
    let mut aggregate = vec![0x78];
    for unit in [&payloads[0], &idr] {
        aggregate.extend_from_slice(&(unit.len() as u16).to_be_bytes());
        aggregate.extend_from_slice(unit);
    }
    let mut stream = AppleH264Stream::new(size);
    let mut desktop = SoftwareDesktop::new(true);
    desktop.resize(size.0, size.1).unwrap();
    for (i, payload) in [&aggregate, &payloads[3]].into_iter().enumerate() {
        let frame = stream
            .push(RtpPacket {
                index: i as u64,
                timestamp: i as u32 * 400,
                marker: true,
                payload_type: 123,
                payload,
            })
            .unwrap()
            .unwrap();
        assert!(desktop.apply(&[frame.into_update()]).h264_painted);
        let pixels = desktop.framebuffer().as_rgba();
        assert_eq!(pixels[0] > pixels[2], i == 0);
    }
    for payload in [
        &[0x78][..],
        &[0x78, 0, 0],
        &[0x78, 0, 2, 0x65],
        &[0x78, 0, 1, 0x78],
    ] {
        let mut stream = AppleH264Stream::new(size);
        assert!(stream
            .push(RtpPacket {
                index: 0,
                timestamp: 0,
                marker: true,
                payload_type: 123,
                payload
            })
            .is_err());
        assert!(stream.needs_keyframe());
    }
}

#[test]
fn authenticated_video_reports_keep_a_still_desktop_alive_and_detect_udp_loss() {
    use remote_media_transport::SrtcpSender;
    use std::time::Duration;
    use vnc_core::apple::media::{AppleVideoLiveness, VideoHealth::*};
    let key = [0x33; 46];
    let mut peer = SrtcpSender::new(&key, 7);
    let mut other = SrtcpSender::new(&[0x44; 46], 7);
    let mut health = AppleVideoLiveness::new(&key);
    let t = Duration::from_secs;
    let rr = [0x80, 201, 0, 1, 0, 0, 0, 7];
    health.received_picture_packet(t(0));
    for sec in 1..=60 {
        health.receive_report(&mut peer.seal(&rr).unwrap(), t(sec));
        assert_eq!(health.check(t(sec)), Receiving);
    }
    let mut replay = peer.seal(&rr).unwrap();
    health.receive_report(&mut replay.clone(), t(61));
    health.receive_report(&mut replay, t(67));
    health.receive_report(&mut other.seal(&rr).unwrap(), t(67));
    assert_eq!(health.check(t(67)), RequestPicture);
    assert_eq!(health.check(t(68)), Receiving);
    health.receive_report(&mut peer.seal(&rr).unwrap(), t(69));
    assert_eq!(health.check(t(69)), RefreshPicture);
    health.received_picture_packet(t(70));
    assert_eq!(health.check(t(75)), Receiving);
    assert_eq!(health.check(t(76)), RequestPicture);
    assert_eq!(health.check(t(85)), Unavailable);
}

#[test]
fn video_sender_reports_distinguish_idle_from_rtp_only_loss() {
    use remote_media_transport::SrtcpSender;
    use std::time::Duration;
    use vnc_core::apple::media::{AppleVideoLiveness, VideoHealth::*};
    let key = [0x22; 46];
    let mut peer = SrtcpSender::new(&key, 8);
    let mut health = AppleVideoLiveness::new(&key);
    let mut sr = [0u8; 28];
    sr[..8].copy_from_slice(&[0x80, 200, 0, 6, 0, 0, 0, 8]);
    let t = Duration::from_secs;
    health.received_picture_packet(t(0));
    for sec in 1..=45 {
        if sec > 30 {
            sr[23] = sec as u8;
        }
        health.receive_report(&mut peer.seal(&sr).unwrap(), t(sec));
        let expected = match sec {
            36 => RequestPicture,
            45 => Unavailable,
            _ => Receiving,
        };
        assert_eq!(health.check(t(sec)), expected);
    }
}
