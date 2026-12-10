//! Sound for Boundary sessions.
//!
//! On the computer being helped: what it plays is captured (WASAPI loopback
//! of the default output device on Windows, ScreenCaptureKit on macOS 13 and
//! later), cut into 10 ms frames, encoded as Opus and handed to
//! `boundary-session`, which sends each frame as a QUIC datagram. Nothing is
//! captured until a helper unmutes.
//!
//! On the helper's side: each packet goes into a jitter buffer that holds
//! 20 to 80 ms, decided by how late packets arrive and by how far video lags
//! sound, and is decoded and played as the speaker asks for it.
//!
//! The pieces are kept apart so each can be tested on its own:
//! [`resample`] and [`frames`] make 48 kHz stereo frames of anything,
//! [`codec`] is Opus, [`jitter`] decides what to play next, and the platform
//! modules only move samples.
pub mod codec;
pub mod frames;
pub mod jitter;
pub mod resample;

#[cfg(any(windows, target_os = "macos"))]
mod capture;
#[cfg(any(windows, target_os = "macos"))]
pub mod player;
#[cfg(any(windows, target_os = "macos"))]
pub use player::Player;

/// Samples a second, on the wire and in the jitter buffer.
pub const SAMPLE_RATE: u32 = 48_000;
/// Channels on the wire.
pub const CHANNELS: usize = 2;
/// Samples per channel in one frame: 10 ms. Opus can go to 5 ms, which
/// saves 5 ms of waiting but doubles the packets and their overhead, about
/// 45 kbit/s more on QUIC, and costs quality at the same rate.
pub const FRAME: usize = 480;
/// How long one frame lasts, in microseconds.
pub const FRAME_MICROS: u64 = 10_000;

/// Whether this build can capture what the computer plays.
pub fn can_capture() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

/// Whether this build can play sound to the speakers.
pub fn can_play() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

/// Start capturing what this computer plays, as a session would when a
/// helper unmutes: for measuring it on its own.
#[cfg(any(windows, target_os = "macos"))]
pub fn open_capture() -> anyhow::Result<Box<dyn boundary_session::audio::AudioCapture>> {
    Ok(Box::new(capture::open()?))
}

/// Let sessions this process hosts send sound. Call once at start; a host
/// without it tells helpers it has no sound.
pub fn install_capture() {
    #[cfg(any(windows, target_os = "macos"))]
    boundary_session::audio::set_capture(std::sync::Arc::new(|| {
        Ok(Box::new(capture::open()?) as Box<dyn boundary_session::audio::AudioCapture>)
    }));
}
