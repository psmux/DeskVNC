//! PCM playout and native macOS AAC-ELD support.
#[cfg(target_os = "macos")]
mod macos;
pub mod playout;
#[cfg(target_os = "macos")]
pub use macos::{EldDecoder, StereoOutput};

pub const CHANNELS: usize = 2;
pub const FRAMES: usize = 480;
pub const SAMPLES: usize = FRAMES * CHANNELS;

#[cfg(target_os = "macos")]
mod player;
#[cfg(target_os = "macos")]
pub use player::{MacAudioOutput, PlaybackStats, Player};
