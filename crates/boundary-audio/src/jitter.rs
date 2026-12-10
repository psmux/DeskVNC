//! What to play next, from packets that arrive late, early, twice or never.
//!
//! The buffer holds packets by sequence number and is asked for one frame
//! every 10 ms by the speaker. It starts playing once it holds its target,
//! 2 to 8 frames (20 to 80 ms), and moves the target from what it sees:
//!
//! * A packet that arrives after its turn, or the buffer running dry, means
//!   the network is more jittery than the target allows: one frame more.
//! * Ten seconds without either: one frame less, down to the floor.
//! * The floor is set from how far video lags sound, so sound waits for
//!   the picture it belongs to rather than running ahead of it.
//! * Holding two frames more than the target for two seconds, as when the
//!   two computers' sound clocks drift apart, drops one, quietly if it can.
//!
//! A missing frame is recovered from the next packet's FEC if that is here,
//! else concealed; three missing in a row with nothing after them is the
//! sound stopping (the host sends nothing for silence), and the buffer
//! starts over on the next packet.
use crate::codec::Source;
use std::collections::BTreeMap;

/// The fewest frames held before playing: 20 ms.
pub const MIN_TARGET: usize = 2;
/// The most: 80 ms.
pub const MAX_TARGET: usize = 8;
/// Frames concealed in a row before the sound counts as stopped.
const MAX_CONCEALED: u32 = 3;
/// Frames without trouble before the target comes down one: 10 s.
const CALM: u64 = 1000;
/// Frames the buffer may run above its target before one is dropped: 2 s.
const OVER_FOR: u64 = 200;
/// Packets in a row after their turn that mean the count started over.
const LATE_RUN: u32 = 3;
/// A gap of more than this many frames is jumped rather than concealed.
const MAX_GAP: u32 = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub received: u64,
    /// Arrived after their turn, or twice.
    pub late: u64,
    /// Frames played from the next packet's FEC or concealed.
    pub recovered: u64,
    pub concealed: u64,
    /// Times the sound stopped and started over.
    pub restarts: u64,
    /// Frames dropped to keep the delay down.
    pub dropped: u64,
    /// Frames played from their own packet.
    pub played: u64,
}

struct Held {
    data: Vec<u8>,
    captured: u64,
}

pub struct Jitter {
    packets: BTreeMap<u32, Held>,
    /// The next sequence number to play, once playing.
    next: Option<u32>,
    /// Frames to hold before starting, from the network.
    need: usize,
    /// The least to hold, from video.
    floor: usize,
    concealed_run: u32,
    /// Packets in a row that came after their turn.
    late_run: u32,
    /// Frames asked for, as a clock.
    ticks: u64,
    /// When the target last went up.
    trouble_at: u64,
    /// Since when the buffer has held more than it needs.
    over_since: Option<u64>,
    counts: Counts,
    /// The stamp of the frame last handed out, for measuring.
    playing: Option<u64>,
}

impl Default for Jitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Jitter {
    pub fn new() -> Self {
        Self {
            packets: BTreeMap::new(),
            next: None,
            need: MIN_TARGET,
            floor: MIN_TARGET,
            concealed_run: 0,
            late_run: 0,
            ticks: 0,
            trouble_at: 0,
            over_since: None,
            counts: Counts::default(),
            playing: None,
        }
    }

    /// Frames held before playing.
    pub fn target(&self) -> usize {
        self.need.max(self.floor).clamp(MIN_TARGET, MAX_TARGET)
    }

    /// Frames held now.
    pub fn held(&self) -> usize {
        self.packets.len()
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// The host's stamp of the frame last played, in microseconds.
    pub fn playing(&self) -> Option<u64> {
        self.playing
    }

    /// The least to hold, in frames, so sound does not run ahead of video.
    pub fn set_floor(&mut self, frames: usize) {
        self.floor = frames.clamp(MIN_TARGET, MAX_TARGET);
    }

    fn trouble(&mut self) {
        self.need = (self.need + 1).min(MAX_TARGET);
        self.trouble_at = self.ticks;
    }

    /// A packet as it arrives.
    pub fn push(&mut self, seq: u32, captured: u64, data: &[u8]) {
        self.counts.received += 1;
        if let Some(next) = self.next
            && seq.wrapping_sub(next) > u32::MAX / 2
        {
            // Its turn has passed.
            self.counts.late += 1;
            self.late_run += 1;
            if self.late_run < LATE_RUN {
                self.trouble();
                return;
            }
            // Many in a row: the host started counting again, as when its
            // capture restarted. Start over from this one.
            self.packets.clear();
            self.next = None;
            self.counts.restarts += 1;
        }
        self.late_run = 0;
        if self.packets.contains_key(&seq) {
            self.counts.late += 1;
            return;
        }
        self.packets.insert(
            seq,
            Held {
                data: data.to_vec(),
                captured,
            },
        );
        // A burst after a long stall would be heard as a long delay: keep the
        // newest that fit.
        while self.packets.len() > MAX_TARGET * 3 {
            if let Some((&first, _)) = self.packets.iter().next() {
                self.packets.remove(&first);
                self.counts.dropped += 1;
                if self.next == Some(first) {
                    self.next = Some(first.wrapping_add(1));
                }
            }
        }
    }

    /// The next frame to play, handed to `decode` while the packet it needs
    /// is borrowed. Called once every 10 ms by the speaker.
    pub fn pop<R>(&mut self, decode: impl FnOnce(Source<'_>) -> R) -> R {
        self.ticks += 1;
        if self.ticks.saturating_sub(self.trouble_at) > CALM && self.need > MIN_TARGET {
            self.need -= 1;
            self.trouble_at = self.ticks;
        }
        let Some(next) = self.next else {
            if self.packets.len() < self.target() {
                return decode(Source::Silence);
            }
            let first = *self.packets.keys().next().expect("held");
            self.next = Some(first);
            return self.pop_at(first, decode);
        };
        self.pop_at(next, decode)
    }

    fn pop_at<R>(&mut self, next: u32, decode: impl FnOnce(Source<'_>) -> R) -> R {
        self.drift(next);
        let next = self.next.unwrap_or(next);
        if let Some(held) = self.packets.remove(&next) {
            self.next = Some(next.wrapping_add(1));
            self.concealed_run = 0;
            self.counts.played += 1;
            self.playing = Some(held.captured);
            return decode(Source::Packet(&held.data));
        }
        let first_after = self.packets.keys().next().copied();
        match first_after {
            Some(first) if first.wrapping_sub(next) > MAX_GAP => {
                // Too far ahead to conceal: start from there.
                self.counts.restarts += 1;
                self.next = Some(first);
                self.pop_at(first, decode)
            }
            Some(first) => {
                self.next = Some(next.wrapping_add(1));
                self.concealed_run += 1;
                self.counts.recovered += 1;
                self.playing = self.playing.map(|p| p + crate::FRAME_MICROS);
                if first == next.wrapping_add(1) {
                    decode(Source::Recover(&self.packets[&first].data))
                } else {
                    decode(Source::Conceal)
                }
            }
            None => {
                self.concealed_run += 1;
                // Ran dry: the network was later than the target allowed,
                // or the sound stopped.
                if self.concealed_run == 1 {
                    self.trouble();
                }
                if self.concealed_run > MAX_CONCEALED {
                    self.next = None;
                    self.concealed_run = 0;
                    self.counts.restarts += 1;
                    self.playing = None;
                    return decode(Source::Silence);
                }
                self.next = Some(next.wrapping_add(1));
                self.counts.concealed += 1;
                decode(Source::Conceal)
            }
        }
    }

    /// Drop a frame when the buffer has held well over its target for a
    /// while: the far side's sound clock runs fast against this one's, or a
    /// burst of late packets landed at once.
    fn drift(&mut self, next: u32) {
        let over = self.packets.len() > self.target() + 2;
        if !over {
            self.over_since = None;
            return;
        }
        let since = *self.over_since.get_or_insert(self.ticks);
        if self.ticks - since >= OVER_FOR && self.packets.remove(&next).is_some() {
            self.next = Some(next.wrapping_add(1));
            self.counts.dropped += 1;
            // Still over soon after: drop again sooner.
            self.over_since = Some(self.ticks - OVER_FOR + 10);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What came out, as letters: P packet, R recovered, C concealed,
    /// S silence.
    fn take(j: &mut Jitter) -> char {
        j.pop(|s| match s {
            Source::Packet(_) => 'P',
            Source::Recover(_) => 'R',
            Source::Conceal => 'C',
            Source::Silence => 'S',
        })
    }

    #[test]
    fn waits_for_its_target_then_plays_in_order() {
        let mut j = Jitter::new();
        j.push(10, 0, &[1]);
        assert_eq!(take(&mut j), 'S');
        j.push(11, 10_000, &[2]);
        assert_eq!(take(&mut j), 'P');
        assert_eq!(j.playing(), Some(0));
        assert_eq!(take(&mut j), 'P');
        assert_eq!(j.playing(), Some(10_000));
    }

    #[test]
    fn a_lost_packet_is_recovered_from_the_next() {
        let mut j = Jitter::new();
        for seq in [0, 1, 3, 4] {
            j.push(seq, 0, &[seq as u8]);
        }
        let played: String = (0..4).map(|_| take(&mut j)).collect();
        assert_eq!(played, "PPRP");
        assert_eq!(j.counts().recovered, 1);
    }

    #[test]
    fn running_dry_raises_the_target_and_silence_starts_over() {
        let mut j = Jitter::new();
        j.push(0, 0, &[0]);
        j.push(1, 0, &[1]);
        assert_eq!(take(&mut j), 'P');
        assert_eq!(take(&mut j), 'P');
        // Nothing more: concealed a few times, then silence.
        let played: String = (0..5).map(|_| take(&mut j)).collect();
        assert_eq!(played, "CCCSS");
        assert_eq!(j.target(), MIN_TARGET + 1);
        assert_eq!(j.counts().restarts, 1);
        // Sound again, much later: it waits for the new target first.
        j.push(500, 0, &[5]);
        j.push(501, 0, &[5]);
        assert_eq!(take(&mut j), 'S');
        j.push(502, 0, &[5]);
        assert_eq!(take(&mut j), 'P');
    }

    #[test]
    fn a_late_packet_is_dropped_and_counted() {
        let mut j = Jitter::new();
        for seq in 0..3 {
            j.push(seq, 0, &[0]);
        }
        take(&mut j);
        take(&mut j);
        j.push(0, 0, &[0]);
        assert_eq!(j.counts().late, 1);
        assert_eq!(j.target(), MIN_TARGET + 1);
    }

    #[test]
    fn a_calm_network_brings_the_target_down() {
        let mut j = Jitter::new();
        j.trouble();
        j.trouble();
        assert_eq!(j.target(), 4);
        let mut seq = 0;
        for _ in 0..(CALM * 2 + 10) {
            j.push(seq, 0, &[0]);
            seq += 1;
            take(&mut j);
        }
        assert_eq!(j.target(), MIN_TARGET);
    }

    #[test]
    fn the_floor_from_video_holds_sound_back() {
        let mut j = Jitter::new();
        j.set_floor(5);
        for seq in 0..4 {
            j.push(seq, 0, &[0]);
            assert_eq!(take(&mut j), 'S');
        }
        j.push(4, 0, &[0]);
        assert_eq!(take(&mut j), 'P');
        j.set_floor(100);
        assert_eq!(j.target(), MAX_TARGET);
    }

    #[test]
    fn a_fast_far_clock_is_trimmed() {
        let mut j = Jitter::new();
        let mut seq = 0;
        // 101 packets for every 100 frames played.
        for tick in 0..2000u32 {
            j.push(seq, 0, &[0]);
            seq += 1;
            if tick % 100 == 0 {
                j.push(seq, 0, &[0]);
                seq += 1;
            }
            take(&mut j);
        }
        assert!(j.held() <= j.target() + 3, "{} held", j.held());
        assert!(j.counts().dropped > 0);
    }

    #[test]
    fn a_big_gap_is_jumped() {
        let mut j = Jitter::new();
        j.push(0, 0, &[0]);
        j.push(1, 0, &[0]);
        take(&mut j);
        j.push(40, 0, &[0]);
        assert_eq!(take(&mut j), 'P');
        assert_eq!(take(&mut j), 'P');
        assert_eq!(j.counts().restarts, 1);
    }

    #[test]
    fn a_host_that_counts_again_from_zero_is_followed() {
        let mut j = Jitter::new();
        for seq in 100..103 {
            j.push(seq, 0, &[0]);
        }
        take(&mut j);
        take(&mut j);
        for seq in 0..3 {
            j.push(seq, 0, &[0]);
        }
        assert_eq!(j.counts().restarts, 1);
        for seq in 3..6 {
            j.push(seq, 0, &[0]);
        }
        assert_eq!(take(&mut j), 'P');
        assert_eq!(j.held(), 3);
    }
}
