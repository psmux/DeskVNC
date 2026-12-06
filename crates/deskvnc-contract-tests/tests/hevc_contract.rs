use remote_media_transport::RtpPacket;
use remote_video_hevc::{AccessUnit, Decoder};
use vnc_core::apple::media::HevcStrips;

// Five x265 8-bit 4:4:4 pictures in decoding order, red/green/blue/white/yellow.
// One IDR opens the sequence; the rest are P pictures without parameter sets.
fn records(mut bytes: &[u8]) -> Vec<&[u8]> {
    let mut list = Vec::new();
    while !bytes.is_empty() {
        let n = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
        list.push(&bytes[4..4 + n]);
        bytes = &bytes[4 + n..];
    }
    list
}
fn samples() -> Vec<&'static [u8]> {
    records(include_bytes!("fixtures/hevc-444-strips.bin"))
}

fn with_repeated_sets(first: &[u8], dependent: &[u8]) -> Vec<u8> {
    let mut sample = Vec::new();
    for nal in records(first)
        .into_iter()
        .filter(|n| matches!(n[0] >> 1, 32..=34))
    {
        sample.extend((nal.len() as u32).to_be_bytes());
        sample.extend(nal);
    }
    sample.extend(dependent);
    sample
}

#[test]
fn repeated_configuration_on_an_intra_strip_keeps_the_shared_decoder() {
    let pictures = samples();
    let repeated = with_repeated_sets(pictures[0], pictures[1]);
    let sample = AccessUnit::parse(&repeated, (256, 128)).unwrap();
    assert!(!sample.independent());
    let mut stream = HevcStrips::new((256, 496));
    stream
        .push(10, packet(0, 0, &aggregate(pictures[0], 0)))
        .unwrap()
        .unwrap();
    let second = stream
        .push(11, packet(0, 0, &aggregate(&repeated, 1)))
        .unwrap()
        .unwrap();
    assert_eq!(second.rect.y, 128);
    assert!(!second.independent);
}

fn aggregate(input: &[u8], don: u16) -> Vec<u8> {
    let mut bytes = vec![96, 1];
    bytes.extend(don.to_be_bytes());
    for nal in records(input) {
        bytes.extend((nal.len() as u16).to_be_bytes());
        bytes.extend(nal);
    }
    bytes
}
fn packet(index: u64, timestamp: u32, payload: &[u8]) -> RtpPacket<'_> {
    RtpPacket {
        index,
        timestamp,
        payload_type: 100,
        marker: true,
        payload,
    }
}

#[test]
fn hevc_preserves_sparse_strip_placement_and_recovers_global_order_at_idr() {
    let sources = [10, 11, 12, 13, 12];
    let pictures = samples();
    let mut stream = HevcStrips::new((256, 496));
    for (i, picture) in pictures.iter().enumerate() {
        let bytes = aggregate(picture, (i as u16).wrapping_sub(1));
        let strip = stream
            .push(
                sources[i],
                packet(
                    if i == 4 { 2 } else { 1 },
                    if i == 4 { 200 } else { 100 },
                    &bytes,
                ),
            )
            .unwrap()
            .unwrap();
        assert_eq!(strip.sample, *picture);
        assert_eq!(strip.independent, i == 0);
        assert_eq!(strip.rect.y, (sources[i] - 10) as u16 * 128);
        assert_eq!(strip.rect.height, if i == 3 { 112 } else { 128 });
        assert_eq!(stream.complete_display(), i >= 3);
    }
    let lost = aggregate(pictures[4], 7);
    assert!(stream.push(11, packet(2, 201, &lost)).unwrap().is_none());
    let deadline = stream
        .reorder_deadline()
        .expect("wait for a reordered packet");
    assert!(stream.poll_ready(deadline).unwrap().is_none());
    assert!(stream.needs_keyframe());
    assert!(
        stream
            .push(10, packet(2, 202, &aggregate(pictures[0], 8)))
            .unwrap()
            .unwrap()
            .independent
    );
    assert!(!stream.complete_display());
}

#[test]
fn hevc_validates_sps_and_rejects_truncated_or_oversized_samples() {
    let pictures = samples();
    assert!(AccessUnit::parse(pictures[0], (256, 128))
        .unwrap()
        .independent());
    assert!(AccessUnit::parse(pictures[0], (512, 128)).is_err());
    assert!(AccessUnit::parse(&pictures[0][..pictures[0].len() - 1], (256, 128)).is_err());
    assert!(AccessUnit::parse(&[255; 8], (256, 128)).is_err());
    assert!(AccessUnit::parse(pictures[0], (0, 0)).is_err());
}

#[test]
#[ignore = "requires hardware HEVC Range Extensions decoding"]
fn hardware_decodes_red_444_picture() {
    let mut pictures = samples();
    let repeated = with_repeated_sets(pictures[0], pictures[1]);
    pictures[1] = &repeated;
    let mut decoder = Decoder::new(&AccessUnit::parse(pictures[0], (256, 128)).unwrap()).unwrap();
    for (sample, color) in pictures.iter().zip([
        [255u8, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255, 255, 255],
        [255, 255, 0],
    ]) {
        let unit = AccessUnit::parse(sample, (256, 128)).unwrap();
        let pixels = decoder.decode(&unit).unwrap();
        assert_eq!(pixels.len(), 256 * 128 * 4);
        for (&pixel, expected) in pixels[..3].iter().zip(color) {
            assert!(
                pixel.abs_diff(expected) < 20,
                "got {:?}, expected {color:?}",
                &pixels[..4]
            );
        }
    }
    assert!(remote_video_hevc::available(), "4K strip capability probe");
}

#[test]
fn hevc_fragments_keep_the_nal_header_and_discard_a_damaged_picture() {
    let pictures = samples();
    let mut stream = HevcStrips::new((256, 496));
    stream
        .push(10, packet(1, 1, &aggregate(pictures[0], 0)))
        .unwrap()
        .unwrap();
    let nals = records(pictures[1]);
    assert_eq!(nals.len(), 1);
    let nal = nals[0];
    let kind = nal[0] >> 1;
    let middle = nal.len() / 2;
    let mut first = vec![98, 1, 128 | kind, 0, 1];
    first.extend_from_slice(&nal[2..middle]);
    let mut last = vec![98, 1, 64 | kind, 0, 1];
    last.extend_from_slice(&nal[middle..]);
    let mut start = packet(7, 1, &first);
    start.marker = false;
    assert!(stream.push(11, start).unwrap().is_none());
    let strip = stream.push(11, packet(8, 1, &last)).unwrap().unwrap();
    assert_eq!(strip.sample, pictures[1]);
    first[4] = 2;
    last[4] = 2;
    let mut start = packet(9, 2, &first);
    start.marker = false;
    stream.push(11, start).unwrap();
    assert!(stream.push(11, packet(11, 2, &last)).unwrap().is_none());
    let deadline = stream
        .reorder_deadline()
        .expect("wait for a reordered packet");
    assert!(stream.poll_ready(deadline).unwrap().is_none());
    assert!(stream.needs_keyframe());
}

#[test]
fn hevc_drains_cross_source_reordering_through_don_wrap() {
    let pictures = samples();
    let mut stream = HevcStrips::new((256, 496));
    let now = std::time::Instant::now();
    let mut delivered = Vec::new();
    for i in [0, 2, 1, 3] {
        let don = u16::MAX.wrapping_add(i as u16);
        let payload = aggregate(pictures[i], don);
        let mut next = stream
            .push_at(10 + i as u32, packet(10, 123, &payload), now)
            .unwrap();
        while let Some(strip) = next {
            assert_eq!(strip.timestamp, 123);
            delivered.push((strip.order, strip.rect.y));
            next = stream.poll_ready(now).unwrap();
        }
    }
    assert_eq!(delivered, [(65535, 0), (0, 128), (1, 256), (2, 384)]);
    assert!(stream.complete_display());
    assert!(!stream.needs_keyframe());
    assert!(stream.reorder_deadline().is_none());
}

#[test]
fn hevc_drains_a_late_middle_fragment_once_without_requesting_an_idr() {
    let pictures = samples();
    let mut stream = HevcStrips::new((256, 496));
    let now = std::time::Instant::now();
    stream
        .push_at(10, packet(0, 0, &aggregate(pictures[0], 0)), now)
        .unwrap()
        .unwrap();
    let nal = records(pictures[1])[0];
    let body = &nal[2..];
    let third = body.len() / 3;
    let kind = nal[0] >> 1;
    let mut frags = [
        vec![98, 1, 128 | kind, 0, 1],
        vec![98, 1, kind, 0, 1],
        vec![98, 1, 64 | kind, 0, 1],
    ];
    frags[0].extend_from_slice(&body[..third]);
    frags[1].extend_from_slice(&body[third..third * 2]);
    frags[2].extend_from_slice(&body[third * 2..]);
    for i in [0, 2, 1] {
        let mut part = packet(7 + i as u64, 42, &frags[i]);
        part.marker = i == 2;
        assert!(stream.push_at(11, part, now).unwrap().is_none());
    }
    let strip = stream.poll_ready(now).unwrap().unwrap();
    assert_eq!(strip.sample, pictures[1]);
    assert_eq!(strip.timestamp, 42);
    assert!(!stream.needs_keyframe());
    assert!(stream.poll_ready(now).unwrap().is_none());
}

/// 8-bit 4:4:4 x265, one 3840x544 IDR and eleven P pictures. A light
/// 320x160 window crosses the seam at y=544. Its x position advances by
/// 384 pixels each timestamp; the bottom two strips are sent just once.
#[test]
#[ignore = "requires hardware HEVC Range Extensions decoding"]
fn hardware_hevc_restores_the_exposed_background_during_a_4k_window_drag() {
    use remote_core::{DecodedRect, RectPayload};
    use remote_video_render::Framebuffer;
    let samples = records(include_bytes!("fixtures/hevc-moving-window-4k.bin"));
    let mut stream = HevcStrips::new((3840, 2160));
    let mut decoder = None;
    let mut framebuffer = Framebuffer::new(3840, 2160);
    let mut don = 0usize;
    for frame in 0..5usize {
        let now = std::time::Instant::now();
        let indices: &[usize] = if frame == 0 { &[0, 2, 1, 3] } else { &[1, 0] };
        let mut delivered = 0;
        for &i in indices {
            let payload = aggregate(samples[don + i], (don + i) as u16);
            let mut strip = stream
                .push_at(
                    10 + i as u32,
                    packet(frame as u64, frame as u32, &payload),
                    now,
                )
                .unwrap();
            while let Some(picture) = strip {
                let unit = AccessUnit::parse(&picture.sample, (3840, 544)).unwrap();
                if picture.independent {
                    decoder = Some(Decoder::new(&unit).unwrap());
                }
                let mut pixels = decoder.as_mut().unwrap().decode(&unit).unwrap();
                pixels.truncate(picture.rect.area() * 4);
                framebuffer
                    .apply(&DecodedRect {
                        rect: picture.rect,
                        payload: RectPayload::Rgba(pixels),
                    })
                    .unwrap();
                delivered += 1;
                strip = stream.poll_ready(now).unwrap();
            }
        }
        assert_eq!(delivered, indices.len());
        don += delivered;
        // Check both sides of the strip boundary, the window edges, all old
        // positions and the two untouched strips after each complete update.
        let x = 160 + frame * 384;
        for y in [479, 480, 500, 543, 544, 600, 639, 640, 1100, 2159] {
            for col in (0..3840).step_by(4) {
                let byte = (y * 3840 + col) * 4;
                let rgb = &framebuffer.as_rgba()[byte..byte + 3];
                let expected = if (480..640).contains(&y) && (x..x + 320).contains(&col) {
                    220
                } else {
                    32 + (y / 544) as u8 * 12
                };
                assert!(
                    rgb.iter().all(|v| v.abs_diff(expected) < 12),
                    "frame {frame}, ({col}, {y}), {rgb:?}, expected {expected}"
                );
            }
        }
    }
    assert_eq!(don, samples.len());
}

#[test]
fn hevc_gap_expiration_keeps_an_already_received_recovery_idr() {
    let pictures = samples();
    let mut stream = HevcStrips::new((256, 496));
    let now = std::time::Instant::now();
    for (index, order) in [(0, 0), (1, 3)] {
        let out = stream
            .push_at(
                10,
                packet(index, order as u32, &aggregate(pictures[0], order)),
                now,
            )
            .unwrap();
        assert_eq!(out.is_some(), index == 0);
    }
    let deadline = stream.reorder_deadline().unwrap();
    let idr = stream.poll_ready(deadline).unwrap().unwrap();
    assert!(idr.independent);
    assert_eq!(idr.order, 3);
    assert!(!stream.needs_keyframe());
    assert_eq!(stream.take_reorder_counts(), (0, 1));
}
