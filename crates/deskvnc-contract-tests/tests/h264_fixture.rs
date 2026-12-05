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
