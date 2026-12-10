//! Cutting captured sound into 10 ms frames of 48 kHz stereo, each with the
//! time its first sample was captured.
use crate::{CHANNELS, FRAME, SAMPLE_RATE, resample};
use std::time::{Duration, Instant};

/// Sound as a device delivered it.
pub struct Chunk {
    /// When its first sample was captured.
    pub at: Instant,
    pub rate: u32,
    pub channels: usize,
    /// Interleaved.
    pub samples: Vec<f32>,
}

/// One frame of [`FRAME`] stereo samples.
pub struct Frame {
    pub at: Instant,
    pub samples: Vec<f32>,
}

/// Turns chunks of any rate and channels into frames.
pub struct Framer {
    resampler: Option<(u32, resample::Resampler)>,
    pending: Vec<f32>,
    /// When the first sample in `pending` was captured.
    start: Option<Instant>,
}

impl Default for Framer {
    fn default() -> Self {
        Self::new()
    }
}

impl Framer {
    pub fn new() -> Self {
        Self {
            resampler: None,
            pending: Vec::with_capacity(FRAME * CHANNELS * 4),
            start: None,
        }
    }

    /// Add a chunk; whole frames come out of [`Framer::frame`].
    pub fn push(&mut self, chunk: Chunk) {
        let stereo = resample::to_stereo(&chunk.samples, chunk.channels);
        if self
            .resampler
            .as_ref()
            .is_none_or(|(rate, _)| *rate != chunk.rate)
        {
            self.resampler = Some((
                chunk.rate,
                resample::Resampler::new(chunk.rate, SAMPLE_RATE),
            ));
        }
        // Samples already waiting were captured before this chunk, at the
        // wire's rate once resampled.
        let waiting = (self.pending.len() / CHANNELS) as u64;
        self.start = Some(
            chunk
                .at
                .checked_sub(Duration::from_micros(
                    waiting * 1_000_000 / SAMPLE_RATE as u64,
                ))
                .unwrap_or(chunk.at),
        );
        if let Some((_, resampler)) = self.resampler.as_mut() {
            resampler.process(&stereo, &mut self.pending);
        }
    }

    /// The next whole frame, if one is ready.
    pub fn frame(&mut self) -> Option<Frame> {
        if self.pending.len() < FRAME * CHANNELS {
            return None;
        }
        let at = self.start?;
        let samples: Vec<f32> = self.pending.drain(..FRAME * CHANNELS).collect();
        self.start = Some(at + Duration::from_micros(crate::FRAME_MICROS));
        Some(Frame { at, samples })
    }

    /// Forget what is waiting, as after a gap in capture.
    pub fn clear(&mut self) {
        self.pending.clear();
        self.start = None;
    }
}

/// Whether a frame is so quiet it need not be sent: under -80 dBFS
/// throughout, below what any speaker turned up makes audible.
pub fn silent(samples: &[f32]) -> bool {
    samples.iter().all(|s| s.abs() < 1e-4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_become_frames_with_their_capture_time() {
        let mut framer = Framer::new();
        let t0 = Instant::now();
        // 15 ms of mono at 48 kHz: one frame and half of the next.
        framer.push(Chunk {
            at: t0,
            rate: 48_000,
            channels: 1,
            samples: vec![0.25; 720],
        });
        let frame = framer.frame().unwrap();
        assert_eq!(frame.samples.len(), FRAME * CHANNELS);
        assert_eq!(frame.at, t0);
        assert!(framer.frame().is_none());
        // The next chunk, captured 15 ms later, completes it.
        framer.push(Chunk {
            at: t0 + Duration::from_millis(15),
            rate: 48_000,
            channels: 1,
            samples: vec![0.25; 240],
        });
        let frame = framer.frame().unwrap();
        assert_eq!(frame.at, t0 + Duration::from_millis(10));
        assert!(!silent(&frame.samples));
        assert!(silent(&[0.0, 0.00001, -0.00002]));
    }

    #[test]
    fn other_rates_make_the_same_number_of_frames() {
        let mut framer = Framer::new();
        let t0 = Instant::now();
        for n in 0..100u32 {
            framer.push(Chunk {
                at: t0 + Duration::from_millis(10 * n as u64),
                rate: 44_100,
                channels: 2,
                samples: vec![0.1; 441 * 2],
            });
        }
        let mut count = 0;
        while framer.frame().is_some() {
            count += 1;
        }
        assert!((99..=100).contains(&count), "{count}");
    }
}
