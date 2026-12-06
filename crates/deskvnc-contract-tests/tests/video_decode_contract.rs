use remote_video_decode::decode_jpeg_rgba;
use vnc_core::encodings::tight::JPEG_8X8_RED_BLUE;

#[test]
fn decode_jpeg_to_rgba_returns_rgba_pixels() {
    let (w, h, rgba) = decode_jpeg_rgba(JPEG_8X8_RED_BLUE, 8, 8).expect("decode");
    assert_eq!((w, h), (8, 8));
    assert_eq!(rgba.len(), 8 * 8 * 4, "expected tightly packed RGBA");

    let px = |x: usize, y: usize| {
        let i = (y * 8 + x) * 4;
        (rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3])
    };

    // JPEG is lossy, so assert dominance rather than exact values.
    for y in [0usize, 7] {
        let (r, g, b, a) = px(1, y);
        assert!(
            r > 150 && g < 90 && b < 90,
            "left half should be red, got {:?}",
            (r, g, b)
        );
        assert_eq!(a, 255, "alpha must be opaque");

        let (r, g, b, a) = px(6, y);
        assert!(
            b > 150 && r < 90 && g < 90,
            "right half should be blue, got {:?}",
            (r, g, b)
        );
        assert_eq!(a, 255, "alpha must be opaque");
    }
}

#[test]
fn decode_jpeg_rejects_garbage_without_panicking() {
    assert!(decode_jpeg_rgba(&[], 8, 8).is_err());
    assert!(decode_jpeg_rgba(b"not a jpeg at all", 8, 8).is_err());
    // Valid header, truncated body: the common hostile shape.
    assert!(decode_jpeg_rgba(&JPEG_8X8_RED_BLUE[..20], 8, 8).is_err());
    // A JPEG bigger than the rect it is meant to fill is refused.
    assert!(decode_jpeg_rgba(JPEG_8X8_RED_BLUE, 8, 8).is_ok());
    assert!(decode_jpeg_rgba(JPEG_8X8_RED_BLUE, 4, 8).is_err());
    assert!(decode_jpeg_rgba(JPEG_8X8_RED_BLUE, 8, 4).is_err());
}

#[test]
fn h264_cpu_decodes_a_cropped_annex_b_sequence_into_ordered_rgba_frames() {
    use crate::h264_fixture::{blue, red, SIZE};
    use remote_video_decode::{CpuH264Decoder, H264AccessUnit};

    let mut decoder = CpuH264Decoder::new(SIZE).unwrap();
    let mut rgba = Vec::new();
    let idr = H264AccessUnit::parse(red(), SIZE).unwrap();
    let delta = H264AccessUnit::parse(blue(), SIZE).unwrap();
    assert!(idr.can_start_decoder());
    assert!(delta.has_picture());
    assert!(!delta.can_start_decoder());
    assert!(!decoder.decode(&delta, &mut rgba).unwrap());
    assert!(rgba.is_empty());
    assert!(decoder.decode(&idr, &mut rgba).unwrap());
    assert_eq!(rgba.len(), 32 * 18 * 4);
    assert!(rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| p[0] > 200 && p[2] < 30 && p[3] == 255));
    assert!(decoder.decode(&delta, &mut rgba).unwrap());
    assert!(rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| p[2] > 200 && p[0] < 30 && p[3] == 255));
}

#[test]
fn h264_access_unit_checks_sps_geometry_and_picture_boundaries() {
    use crate::h264_fixture::{blue, red, SIZE};
    use remote_video_decode::{H264AccessUnit, H264Error};

    assert!(matches!(
        H264AccessUnit::parse(red(), (16, 18)),
        Err(H264Error::Geometry)
    ));
    assert!(matches!(
        H264AccessUnit::parse(red(), (32, 17)),
        Err(H264Error::Geometry)
    ));
    assert!(H264AccessUnit::parse(&[0, 0, 1, 0x67, 100], SIZE).is_err());
    assert!(H264AccessUnit::parse(&[red(), blue()].concat(), SIZE).is_err());
}

#[test]
fn apple_4k_sps_permits_five_reference_pictures_and_caps_the_sixth() {
    use remote_video_decode::{H264AccessUnit, H264Error};
    // Codec parameters only, from the 3840x2160 single-tile Mac encoder.
    let mut sps = hex::decode("0000000127640033ac1314600f0010fa6e181a0204").unwrap();
    let unit = H264AccessUnit::parse(&sps, (3840, 2160)).unwrap();
    assert!(!unit.has_picture());
    sps[11] = 0x70; // max_num_ref_frames = 6 instead of 5
    assert!(matches!(
        H264AccessUnit::parse(&sps, (3840, 2160)),
        Err(H264Error::AccessUnit)
    ));
}

#[test]
fn moving_window_restores_background_after_reference_only_decode() {
    use crate::h264_fixture::{assert_window_position, moving_window, MOVING_SIZE};
    use remote_video_decode::{CpuH264Decoder, H264AccessUnit};
    let size = MOVING_SIZE;
    let mut decoder = CpuH264Decoder::new(size).unwrap();
    let mut rgba = Vec::new();
    for (index, data) in moving_window().into_iter().enumerate() {
        let unit = H264AccessUnit::parse(data, size).unwrap();
        if index % 2 == 1 {
            assert!(decoder.decode_reference(&unit).unwrap());
        } else {
            assert!(decoder.decode(&unit, &mut rgba).unwrap());
            assert_window_position(&rgba, index);
        }
    }
}
