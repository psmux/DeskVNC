//! Opus at 48 kHz stereo, one 10 ms frame a packet.
//!
//! The encoder runs in restricted low delay mode: CELT only, 2.5 ms of
//! lookahead where the general mode adds 4 ms more to line up with SILK.
//! SILK is what carries Opus's in band FEC, and SILK is only chosen for
//! speech at low rates anyway: desktop sound at 96 kbit/s is coded with CELT
//! whatever the mode, so the general mode would add delay and no FEC. A
//! lost packet is concealed by the decoder instead, and the decoder still
//! asks the next packet for FEC first, which costs nothing when it has none.
use crate::{CHANNELS, FRAME, SAMPLE_RATE};
use anyhow::{Context, Result};

/// Bits a second of Opus while sound plays.
pub const BITRATE: u32 = 96_000;
/// Bytes each packet adds around the Opus data: the 13 of the sound
/// header, and about 45 of QUIC, UDP and IP.
pub const OVERHEAD: u32 = 58;
/// What the link carries while sound plays, overhead included.
pub const fn wire_bitrate() -> u32 {
    BITRATE + OVERHEAD * 8 * (SAMPLE_RATE / FRAME as u32)
}

pub struct Encoder(opus::Encoder);

impl Encoder {
    pub fn new() -> Result<Self> {
        let mut encoder = opus::Encoder::new(
            SAMPLE_RATE,
            opus::Channels::Stereo,
            opus::Application::LowDelay,
        )
        .context("Cannot start the Opus encoder")?;
        encoder.set_bitrate(opus::Bitrate::Bits(BITRATE as i32))?;
        encoder.set_vbr(true)?;
        encoder.set_vbr_constraint(true)?;
        // Silence costs nearly nothing, and a silent frame is not sent at
        // all (`crate::frames::silent`).
        encoder.set_dtx(true)?;
        Ok(Self(encoder))
    }

    /// One frame of [`FRAME`] interleaved stereo samples as a packet.
    pub fn encode(&mut self, frame: &[f32]) -> Result<Vec<u8>> {
        debug_assert_eq!(frame.len(), FRAME * CHANNELS);
        let mut out = vec![0; 1275];
        let length = self.0.encode_float(frame, &mut out)?;
        out.truncate(length);
        Ok(out)
    }
}

pub struct Decoder(opus::Decoder);

/// What to make the next frame from.
#[derive(Debug, PartialEq, Eq)]
pub enum Source<'a> {
    /// Its own packet.
    Packet(&'a [u8]),
    /// It was lost: the FEC in the packet after it, if any, else
    /// concealment.
    Recover(&'a [u8]),
    /// It was lost and nothing follows yet: concealment.
    Conceal,
    /// Nothing to play.
    Silence,
}

impl Decoder {
    pub fn new() -> Result<Self> {
        Ok(Self(
            opus::Decoder::new(SAMPLE_RATE, opus::Channels::Stereo)
                .context("Cannot start the Opus decoder")?,
        ))
    }

    /// One frame into `out`, which holds [`FRAME`] stereo samples.
    pub fn decode(&mut self, source: Source<'_>, out: &mut [f32]) {
        debug_assert_eq!(out.len(), FRAME * CHANNELS);
        let result = match source {
            Source::Packet(data) => self.0.decode_float(data, out, false),
            Source::Recover(next) => self.0.decode_float(next, out, true),
            Source::Conceal => self.0.decode_float(&[], out, false),
            Source::Silence => {
                out.fill(0.0);
                return;
            }
        };
        // A packet that does not decode is concealed, never played as noise.
        if !matches!(result, Ok(n) if n == FRAME) && self.0.decode_float(&[], out, false).is_err() {
            out.fill(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frame: usize) -> Vec<f32> {
        (0..FRAME)
            .flat_map(|i| {
                let t = (frame * FRAME + i) as f32 / SAMPLE_RATE as f32;
                let s = 0.5 * (t * 440.0 * std::f32::consts::TAU).sin();
                [s, s]
            })
            .collect()
    }

    #[test]
    fn a_tone_survives_the_codec_and_a_loss_is_concealed() {
        let mut encoder = Encoder::new().unwrap();
        let mut decoder = Decoder::new().unwrap();
        let mut out = vec![0.0; FRAME * CHANNELS];
        let mut bytes = 0;
        let packets: Vec<Vec<u8>> = (0..50).map(|n| encoder.encode(&tone(n)).unwrap()).collect();
        for (n, packet) in packets.iter().enumerate() {
            bytes += packet.len();
            let source = if n == 30 {
                Source::Recover(&packets[31])
            } else {
                Source::Packet(packet)
            };
            decoder.decode(source, &mut out);
            if n > 5 {
                let energy: f32 = out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32;
                // A sine of 0.5 has a mean square of 0.125; concealment
                // keeps it within reason.
                assert!(energy > 0.02 && energy < 0.3, "frame {n}: {energy}");
            }
        }
        // Near the bit rate asked: 50 frames are half a second.
        let rate = bytes * 8 * 2;
        assert!(
            rate > BITRATE as usize / 2 && rate < BITRATE as usize * 2,
            "{rate}"
        );
        decoder.decode(Source::Conceal, &mut out);
        decoder.decode(Source::Silence, &mut out);
        assert!(out.iter().all(|s| *s == 0.0));
        decoder.decode(Source::Packet(&[0xff, 0xff, 0xff]), &mut out);
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn the_wire_rate_counts_packet_overhead() {
        assert_eq!(wire_bitrate(), 96_000 + 58 * 8 * 100);
    }
}
