use std::time::Duration;

/// Receiver-side measurements for the AVConference video RCTL report. Times
/// are monotonic offsets from the start of this negotiated media leg.
#[derive(Default)]
pub struct AppleRateFeedback {
    latest: Option<(u32, Duration)>,
    first_arrival: Duration,
    elapsed_ticks: u64,
    received: u16,
    short_delay: f64,
    floor_delay: f64,
}

impl AppleRateFeedback {
    /// Count authenticated video RTP, including fragments of the same picture.
    /// Only the first arrival for each advancing timestamp samples transit delay.
    pub fn received(&mut self, timestamp: u32, at: Duration) {
        self.received = self.received.wrapping_add(1);
        if let Some((previous, _)) = self.latest {
            let step = timestamp.wrapping_sub(previous) as i32;
            if step < 0 {
                return;
            }
            if step > 0 {
                self.elapsed_ticks += step as u64;
                let lag = at.saturating_sub(self.first_arrival).as_secs_f64()
                    - self.elapsed_ticks as f64 / 24_000.0;
                if lag - self.short_delay > 30.0 || self.floor_delay - lag > 30.0 {
                    self.reset_clock(at);
                } else {
                    self.short_delay += (lag - self.short_delay) * 0.1;
                    self.floor_delay = (self.floor_delay + (lag - self.floor_delay) * 0.0001)
                        .min(self.short_delay);
                }
            }
        } else {
            self.reset_clock(at);
        }
        self.latest = Some((timestamp, at));
    }

    fn reset_clock(&mut self, at: Duration) {
        self.first_arrival = at;
        self.elapsed_ticks = 0;
        self.short_delay = 0.0;
        self.floor_delay = 0.0;
    }

    /// Standalone RTCP APP packet, before SRTCP protection.
    pub fn report(&self, sender: u32, now: Duration) -> Option<[u8; 32]> {
        let (timestamp, arrival) = self.latest?;
        let mut bytes = [0; 32];
        bytes[..4].copy_from_slice(&[0x80, 204, 0, 7]);
        bytes[4..8].copy_from_slice(&sender.to_be_bytes());
        bytes[8..16].copy_from_slice(b"RCTL\x85\0\0\x04");
        bytes[16..18].copy_from_slice(&((timestamp >> 8) as u16).to_be_bytes());
        let hold_ms = now.saturating_sub(arrival).as_millis().min(65535) as u16;
        bytes[22..24].copy_from_slice(&hold_ms.to_be_bytes());
        let clock = (now.as_micros() * 1024 / 1_000_000) as u16;
        bytes[24..26].copy_from_slice(&clock.to_be_bytes());
        let delay = ((self.short_delay - self.floor_delay) * 8192.0) as u16;
        bytes[26..28].copy_from_slice(&delay.to_be_bytes());
        bytes[28..30].copy_from_slice(&(self.received & 0x0fff).to_be_bytes());
        bytes[30..].copy_from_slice(&60_000u16.to_be_bytes());
        Some(bytes)
    }
}
