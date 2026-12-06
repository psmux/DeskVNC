// Synthetic FFmpeg/libx264 fixture, 32x18, two frames, scene cuts disabled.
// Red is an IDR with SPS/PPS. Blue is a P picture using the same parameters.
const STREAM: &[u8] = include_bytes!("fixtures/h264-red-blue-32x18.264");

pub const SIZE: (u16, u16) = (32, 18);
pub fn red() -> &'static [u8] {
    &STREAM[..682]
}
pub fn blue() -> &'static [u8] {
    &STREAM[682..]
}

// Synthetic High-profile I/P stream, five references, three slices per picture.
// As on the Mac, the VUI does not specify a reordering limit. A 960x720
// window moves 120 pixels per picture over a dark 3840x2160 desktop.
pub const MOVING_SIZE: (u16, u16) = (3840, 2160);
pub fn moving_window() -> Vec<&'static [u8]> {
    let data = include_bytes!("fixtures/h264-moving-window-4k.264");
    let starts: Vec<_> = data
        .windows(5)
        .enumerate()
        .filter_map(|(i, b)| (b == [0, 0, 0, 1, 9]).then_some(i))
        .chain(std::iter::once(data.len()))
        .collect();
    assert_eq!(starts.len(), 10);
    starts.windows(2).map(|p| &data[p[0]..p[1]]).collect()
}

pub fn assert_window_position(pixels: &[u8], picture: usize) {
    let (width, height) = (usize::from(MOVING_SIZE.0), usize::from(MOVING_SIZE.1));
    assert_eq!(pixels.len(), width * height * 4);
    let left = 240 + 120 * picture;
    for y in (4..height).step_by(16) {
        for x in (4..width).step_by(16) {
            let pixel = pixels[(y * width + x) * 4];
            let inside = (left..left + 960).contains(&x) && (480..1200).contains(&y);
            assert!(
                if inside { pixel > 160 } else { pixel < 85 },
                "picture {picture}, ({x},{y}), pixel {pixel}"
            );
        }
    }
}
