//! Changing the number of channels and the sample rate of interleaved f32.
//!
//! Linear interpolation: cheap, no lookahead so it adds no delay, and for
//! the 44.1 to 48 kHz steps devices use, good enough for a remote desktop.
//! Most devices already run at 48 kHz, where nothing is done at all.

/// Interleaved samples of `channels` as stereo: mono is copied to both
/// sides, and of more than two the first two (front left and right) are
/// kept.
pub fn to_stereo(input: &[f32], channels: usize) -> Vec<f32> {
    match channels {
        2 => input.to_vec(),
        0 => Vec::new(),
        1 => input.iter().flat_map(|&s| [s, s]).collect(),
        n => input
            .chunks_exact(n)
            .flat_map(|frame| [frame[0], frame[1]])
            .collect(),
    }
}

/// Stereo `input` spread over `channels`: left and right to the first two,
/// silence to the rest, and mono as their average.
pub fn from_stereo(input: &[f32], channels: usize, out: &mut Vec<f32>) {
    match channels {
        2 => out.extend_from_slice(input),
        0 => {}
        1 => out.extend(input.chunks_exact(2).map(|p| (p[0] + p[1]) * 0.5)),
        n => {
            for pair in input.chunks_exact(2) {
                out.push(pair[0]);
                out.push(pair[1]);
                out.extend(std::iter::repeat_n(0.0, n - 2));
            }
        }
    }
}

/// A stream of stereo samples from one rate to another, carried across
/// calls so that chunks join without a click.
pub struct Resampler {
    /// Input frames per output frame.
    step: f64,
    /// Where the next output frame falls, in input frames counted from the
    /// start of the next chunk; -1 is the last frame of the chunk before.
    pos: f64,
    last: [f32; 2],
    same: bool,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self {
            step: from as f64 / to.max(1) as f64,
            pos: 0.0,
            last: [0.0; 2],
            same: from == to,
        }
    }

    /// Stereo `input` at the first rate, added to `out` at the second.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.same {
            out.extend_from_slice(input);
            return;
        }
        let frames = input.len() / 2;
        if frames == 0 {
            return;
        }
        let at = |i: isize, c: usize| -> f32 {
            if i < 0 {
                self.last[c]
            } else {
                input[i as usize * 2 + c]
            }
        };
        let end = frames as f64 - 1.0;
        while self.pos < end {
            let i = self.pos.floor();
            let frac = (self.pos - i) as f32;
            let i = i as isize;
            for c in 0..2 {
                let (a, b) = (at(i, c), at(i + 1, c));
                out.push(a + (b - a) * frac);
            }
            self.pos += self.step;
        }
        self.pos -= frames as f64;
        self.last = [input[(frames - 1) * 2], input[(frames - 1) * 2 + 1]];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_mapped_both_ways() {
        assert_eq!(to_stereo(&[0.5, -0.5], 1), vec![0.5, 0.5, -0.5, -0.5]);
        assert_eq!(
            to_stereo(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 3),
            vec![1.0, 2.0, 4.0, 5.0]
        );
        let mut out = Vec::new();
        from_stereo(&[1.0, 0.0], 1, &mut out);
        assert_eq!(out, vec![0.5]);
        out.clear();
        from_stereo(&[1.0, 2.0], 4, &mut out);
        assert_eq!(out, vec![1.0, 2.0, 0.0, 0.0]);
    }

    #[test]
    fn the_same_rate_passes_through() {
        let mut r = Resampler::new(48_000, 48_000);
        let mut out = Vec::new();
        r.process(&[0.1, 0.2, 0.3, 0.4], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3, 0.4]);
    }

    #[test]
    fn a_second_of_sound_stays_a_second_and_stays_smooth() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (96_000, 48_000)] {
            let mut r = Resampler::new(from, to);
            let mut out = Vec::new();
            // A 440 Hz tone in chunks of 10 ms, as a device delivers it.
            let chunk = from as usize / 100;
            for n in 0..100 {
                let input: Vec<f32> = (0..chunk)
                    .flat_map(|i| {
                        let t = (n * chunk + i) as f32 / from as f32;
                        let s = (t * 440.0 * std::f32::consts::TAU).sin();
                        [s, s]
                    })
                    .collect();
                r.process(&input, &mut out);
            }
            let frames = out.len() / 2;
            assert!(
                (frames as i64 - to as i64).abs() <= 2,
                "{from} to {to}: {frames}"
            );
            // No jump bigger than a 440 Hz sine can make between samples.
            let most = 440.0 * std::f32::consts::TAU / to as f32 * 1.05;
            for pair in out.chunks_exact(2).collect::<Vec<_>>().windows(2) {
                assert!((pair[1][0] - pair[0][0]).abs() <= most, "{from} to {to}");
            }
        }
    }
}
