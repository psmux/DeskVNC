//! How much a host may have on its way to a helper, and how fast video may
//! go, from what the helper's acknowledgements say about the link.
//!
//! The congestion window was the limit before. On a link that queues deeply,
//! a VPN tunnel or a home router, the window keeps growing until packets are
//! lost, and by then seconds of screens wait in the queue: India to an
//! iMac in the US over Cloudflare WARP showed a 300 ms link with 2.4 s of
//! lag at p90 while video moved. So the pacer times every update from its
//! write to the helper saying it was shown. The quickest of those over the
//! last few seconds is the link without a queue; the bytes the helper took
//! over the time they took is what the link carries. About two round trips
//! and a half of that may be on the way, and video aims under it, lower as soon as the
//! round trip grows past the quickest one and higher again, slowly, while it
//! does not. A link that changes speed is followed within a round trip.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How long the quickest round trip is remembered. A route that changed for
/// good is picked up after this.
const MIN_RTT_WINDOW: Duration = Duration::from_secs(10);
/// How long the best delivery rate is remembered. Short, so a link that got
/// slower is believed within a couple of seconds.
const RATE_WINDOW: Duration = Duration::from_secs(2);
/// Round trips of data allowed on the way: one fills the link, the half
/// covers a helper's decoding and acknowledgements that bunch up.
const IN_FLIGHT_GAIN: f64 = 1.5;
/// A sender that has not waited for room for this long has stopped filling
/// the link.
const FULL_FOR: Duration = Duration::from_secs(1);
/// Video bit rate never goes below or above these.
pub(crate) const MIN_BITRATE: f64 = 300_000.0;
pub(crate) const MAX_BITRATE: f64 = 16_000_000.0;

struct Sent {
    seq: u64,
    bytes: u64,
    at: Instant,
    /// Bytes the helper had taken when this one was written.
    delivered: u64,
    delivered_at: Instant,
}

pub(crate) struct Pace {
    sent: VecDeque<Sent>,
    /// Bytes the helper has said it took, in all.
    delivered: u64,
    delivered_at: Instant,
    /// Round trips seen, quickest kept: (when, round trip).
    rtts: VecDeque<(Instant, Duration)>,
    /// Delivery rates seen, best kept: (when, bits a second).
    rates: VecDeque<(Instant, f64)>,
    /// The latest delivery rates, smoothed.
    recent: Option<f64>,
    /// The latest round trips with the time to put their bytes on the wire
    /// taken off, smoothed: what the queue adds is this less the quickest.
    smoothed: Option<Duration>,
    /// What video aims at, in bits a second, once the link has been seen.
    target: Option<f64>,
    /// When the target last moved, so it moves once a round trip at most.
    moved: Instant,
    /// What the congestion window said video could have, the start before
    /// the pacer has seen enough.
    fallback: f64,
    /// Since when, and until when, the sender has had to wait for room.
    /// Only a couple of round trips into that does what arrives say what
    /// the link can carry; while a pointer moves, and just after, it says
    /// only how little was sent.
    full: Option<(Instant, Instant)>,
    /// When an acknowledgement last took something off the list.
    answered: Instant,
}

impl Pace {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            sent: VecDeque::new(),
            delivered: 0,
            delivered_at: now,
            rtts: VecDeque::new(),
            rates: VecDeque::new(),
            recent: None,
            smoothed: None,
            target: None,
            moved: now,
            fallback: MAX_BITRATE,
            full: None,
            answered: now,
        }
    }

    pub(crate) fn on_send(&mut self, seq: u64, bytes: u64, now: Instant) {
        self.sent.push_back(Sent {
            seq,
            bytes,
            at: now,
            delivered: self.delivered,
            delivered_at: self.delivered_at,
        });
    }

    /// The helper has shown everything up to `acked`.
    pub(crate) fn on_ack(&mut self, acked: u64, now: Instant) {
        while self.sent.front().is_some_and(|s| s.seq <= acked) {
            let s = self.sent.pop_front().expect("checked above");
            self.answered = now;
            self.delivered += s.bytes;
            self.delivered_at = now;
            let rtt = now.saturating_duration_since(s.at);
            // As BBR does: what arrived since this one left, over the longer
            // of the time it took to send and the time it took to arrive.
            let span = now
                .saturating_duration_since(s.delivered_at)
                .max(rtt)
                .max(Duration::from_millis(1));
            let rate = (self.delivered - s.delivered) as f64 * 8.0 / span.as_secs_f64();
            push_best(&mut self.rates, now, rate, RATE_WINDOW, |new, old| {
                new >= old
            });
            self.recent = Some(self.recent.map_or(rate, |old| (old * 3.0 + rate) / 4.0));
            push_best(&mut self.rtts, now, rtt, MIN_RTT_WINDOW, |new, old| {
                new <= old
            });
            // A big update spends time going onto the wire, which is not
            // queueing; take it off before judging the queue.
            let wire = self.rate().map_or(Duration::ZERO, |r| {
                Duration::from_secs_f64(s.bytes as f64 * 8.0 / r)
            });
            let seen = rtt.saturating_sub(wire);
            self.smoothed = Some(match self.smoothed {
                // Quick to forget: on a slow link a picture is acknowledged
                // every second or so, and a queue long gone held video down.
                Some(old) => (old * 3 + seen) / 4,
                None => seen,
            });
        }
        self.steer(now);
    }

    /// The sender is waiting for room.
    pub(crate) fn on_full(&mut self, now: Instant) {
        self.full = Some(match self.full {
            Some((since, last)) if now.saturating_duration_since(last) < FULL_FOR => (since, now),
            _ => (now, now),
        });
    }

    /// Since when the helper has said nothing about what is on its way: the
    /// later of the oldest update still waiting going out and the last
    /// acknowledgement that took one off. `None` with nothing waiting.
    pub(crate) fn unanswered_since(&self) -> Option<Instant> {
        let oldest = self.sent.front()?.at;
        Some(oldest.max(self.answered))
    }

    /// Updates waiting to be shown.
    pub(crate) fn count(&self) -> usize {
        self.sent.len()
    }

    /// Updates of more than `bytes` waiting to be shown.
    pub(crate) fn count_over(&self, bytes: u64) -> usize {
        self.sent.iter().filter(|s| s.bytes > bytes).count()
    }

    /// Bytes waiting to be shown.
    pub(crate) fn bytes(&self) -> u64 {
        self.sent.iter().map(|s| s.bytes).sum()
    }

    /// The quickest round trip lately.
    pub(crate) fn min_rtt(&self) -> Option<Duration> {
        self.rtts.front().map(|(_, rtt)| *rtt)
    }

    /// What the link has carried lately, in bits a second.
    pub(crate) fn rate(&self) -> Option<f64> {
        self.rates.front().map(|(_, rate)| *rate)
    }

    /// Bytes that may be on their way, never more than the congestion
    /// window allows. With no queue, all of it: a window switch or the
    /// first screen of a scroll after a quiet spell goes out at once. Held
    /// to what the link had carried while a pointer moved, 294 kbit/s, a
    /// window switch on the i5 waited one and two round trips for room, 200
    /// and 470 ms, which is the freeze a person feels. With a little queue,
    /// one and a half round trips of what the link carries. Once it has
    /// queued, one round trip of what arrives now, so a link that just got
    /// slower is not handed seconds of screens at the old rate. Video's own
    /// rate ([`Pace::bitrate`]) is what keeps motion from filling the queue.
    pub(crate) fn limit(&self, window: u64, floor: u64) -> u64 {
        match (self.rate(), self.min_rtt(), self.queue()) {
            (Some(best), Some(rtt), Some(queue)) if queue > allowed(rtt) / 2 => {
                let (rate, gain) = match self.recent {
                    Some(recent) if queue > allowed(rtt) => (recent.min(best), 1.0),
                    _ => (best, IN_FLIGHT_GAIN),
                };
                let bdp = rate / 8.0 * rtt.as_secs_f64() * gain;
                (bdp as u64).clamp(floor, window.max(floor))
            }
            _ => window.max(floor),
        }
    }

    /// The bit rate video should aim at, or `fallback` before the link has
    /// been seen.
    pub(crate) fn bitrate(&mut self, fallback: u32) -> u32 {
        self.fallback = fallback as f64;
        match self.target {
            Some(t) => t.min(fallback.max(MIN_BITRATE as u32) as f64) as u32,
            None => fallback,
        }
    }

    /// How long the queue makes each screen wait now.
    pub(crate) fn queue(&self) -> Option<Duration> {
        Some(self.smoothed?.saturating_sub(self.min_rtt()?))
    }

    fn steer(&mut self, now: Instant) {
        let (Some(rate), Some(rtt), Some(queue)) = (self.rate(), self.min_rtt(), self.queue())
        else {
            return;
        };
        let target = *self
            .target
            .get_or_insert(self.fallback.clamp(MIN_BITRATE, MAX_BITRATE));
        if now.saturating_duration_since(self.moved) < rtt.max(Duration::from_millis(50)) {
            return;
        }
        // What arrives is a ceiling only once the sender has kept the link
        // full for a couple of round trips.
        let full = self.full.is_some_and(|(since, last)| {
            now.saturating_duration_since(last) < FULL_FOR
                && now.saturating_duration_since(since) > rtt * 2
        });
        let ceiling = if full { rate } else { f64::INFINITY };
        // A little queue is normal; past it, back off by how bad it is.
        let allowed = allowed(rtt);
        let next = if queue > allowed * 3 {
            target * 0.6
        } else if queue > allowed {
            target * 0.85
        } else if queue > allowed / 2 {
            // A queue starting: hold, and come down to what arrives.
            target.min(ceiling * 1.05)
        } else {
            // Room: climb, though not far past what the link has shown. By
            // the round trips that passed, not once an acknowledgement: at
            // the floor a picture went every second and a half, and video
            // stayed there long after the link came back.
            let trips = now.saturating_duration_since(self.moved).as_secs_f64()
                / rtt.as_secs_f64().max(0.05);
            (target * 1.12f64.powf(trips.min(6.0))).min(ceiling * 1.25)
        };
        self.target = Some(next.clamp(MIN_BITRATE, MAX_BITRATE));
        self.moved = now;
    }
}

/// The queue a link may have before video backs off.
fn allowed(rtt: Duration) -> Duration {
    (rtt / 4).max(Duration::from_millis(40))
}

/// Keep `value` in a windowed best-of, oldest first, where `better` says the
/// new value beats an old one. The front is the best in the window.
fn push_best<T: Copy>(
    list: &mut VecDeque<(Instant, T)>,
    now: Instant,
    value: T,
    window: Duration,
    better: impl Fn(T, T) -> bool,
) {
    while list.back().is_some_and(|(_, old)| better(value, *old)) {
        list.pop_back();
    }
    list.push_back((now, value));
    while list
        .front()
        .is_some_and(|(at, _)| now.saturating_duration_since(*at) > window)
    {
        list.pop_front();
    }
}

/// What video may use of `bits` a second while sound takes `audio` of them
/// (`crate::audio`). Sound is small, 100 to 150 kbit/s with its packets'
/// overhead, and goes first: a picture late by a frame is not heard, a gap
/// in sound is. Never below the least video goes at.
pub(crate) fn less_audio(bits: u32, audio: u32) -> u32 {
    if audio == 0 {
        return bits;
    }
    bits.saturating_sub(audio).max(MIN_BITRATE as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link with a queue in front of it, sent a picture every 16 ms at
    /// the pacer's bit rate whenever the pacer allows.
    struct Link {
        pace: Pace,
        now: Instant,
        seq: u64,
        /// When the link has finished with what is queued.
        free: Instant,
        arrivals: VecDeque<(Instant, u64)>,
        bits: f64,
        base: Duration,
        /// Sending pictures; when not, a small update a second, as a pointer.
        busy: bool,
    }
    impl Link {
        fn new() -> Self {
            let now = Instant::now();
            Self {
                pace: Pace::new(now),
                now,
                seq: 0,
                free: now,
                arrivals: VecDeque::new(),
                bits: 1e6,
                busy: true,
                base: Duration::ZERO,
            }
        }
        fn run(&mut self, bits: f64, base: Duration, secs: u64) {
            self.bits = bits;
            self.base = base;
            self.run_for(Duration::from_secs(secs));
        }
        fn run_for(&mut self, time: Duration) {
            let (bits, base) = (self.bits, self.base);
            let end = self.now + time;
            while self.now < end {
                while self.arrivals.front().is_some_and(|(at, _)| *at <= self.now) {
                    let (_, seq) = self.arrivals.pop_front().unwrap();
                    self.pace.on_ack(seq, self.now);
                }
                let room = self.pace.count() == 0
                    || self.pace.bytes() < self.pace.limit(4_000_000, 128 * 1024);
                if !room {
                    self.pace.on_full(self.now);
                }
                // Idle, a pointer's update a second.
                let due = self.busy || self.seq.is_multiple_of(60);
                if room && due {
                    let bytes = if self.busy {
                        (self.pace.bitrate(6_000_000) as f64 / 8.0 / 60.0) as u64
                    } else {
                        3000
                    };
                    self.seq += 1;
                    self.pace.on_send(self.seq, bytes, self.now);
                    self.free = self.free.max(self.now)
                        + Duration::from_secs_f64(bytes as f64 * 8.0 / bits);
                    self.arrivals.push_back((self.free + base, self.seq));
                } else if !self.busy {
                    self.seq += 1;
                    self.pace.on_send(self.seq, 0, self.now);
                    self.arrivals.push_back((self.now + base, self.seq));
                }
                self.now += Duration::from_millis(16);
            }
        }
        /// How long a picture sent now would wait in the queue.
        fn waiting(&self) -> Duration {
            self.free.saturating_duration_since(self.now)
        }
    }

    #[test]
    fn a_slow_link_gets_a_short_queue() {
        let mut link = Link::new();
        // 4 Mbit/s with a 300 ms round trip, as a phone tether to the US.
        link.run(4e6, Duration::from_millis(300), 10);
        let (mut worst, mut sent) = (Duration::ZERO, 0);
        for _ in 0..100 {
            let before = link.pace.delivered;
            link.run(4e6, Duration::from_millis(300), 0);
            link.run_for(Duration::from_millis(100));
            worst = worst.max(link.waiting());
            sent += link.pace.delivered - before;
        }
        assert!(
            worst < Duration::from_millis(250),
            "queue reached {worst:?}"
        );
        // Most of the link is used: 10 s at 4 Mbit/s is 5 MB.
        assert!(sent > 3_500_000, "{sent} bytes in 10 s");
        let rtt = link.pace.min_rtt().unwrap();
        assert!(rtt >= Duration::from_millis(300) && rtt < Duration::from_millis(400));
    }

    #[test]
    fn a_link_that_slows_down_is_followed() {
        let mut link = Link::new();
        link.run(8e6, Duration::from_millis(300), 15);
        let before = link.pace.bitrate(6_000_000);
        link.run(1.5e6, Duration::from_millis(300), 10);
        let after = link.pace.bitrate(6_000_000);
        assert!(after < before, "{after} after {before}");
        assert!(after <= 1_650_000, "rate {after} on a 1.5 Mbit/s link");
        assert!(
            link.waiting() < Duration::from_millis(400),
            "queue {:?}",
            link.waiting()
        );
    }

    #[test]
    fn a_link_that_speeds_up_is_climbed() {
        let mut link = Link::new();
        link.run(1.5e6, Duration::from_millis(100), 10);
        let before = link.pace.bitrate(6_000_000);
        link.run(20e6, Duration::from_millis(100), 15);
        let after = link.pace.bitrate(6_000_000);
        assert!(after > before * 2, "{after} after {before}");
    }

    #[test]
    fn a_quiet_spell_does_not_hold_video_down() {
        let mut link = Link::new();
        link.run(8e6, Duration::from_millis(300), 5);
        // A pointer moving for ten seconds sends next to nothing.
        link.busy = false;
        link.run(8e6, Duration::from_millis(300), 10);
        link.busy = true;
        link.run(8e6, Duration::from_millis(300), 2);
        let rate = link.pace.bitrate(6_000_000);
        assert!(rate >= 3_000_000, "video at {rate} two seconds into motion");
    }

    #[test]
    fn silence_is_counted_from_the_last_answer() {
        let start = Instant::now();
        let mut pace = Pace::new(start);
        assert_eq!(pace.unanswered_since(), None);
        let later = |ms| start + Duration::from_millis(ms);
        pace.on_send(1, 1000, later(10));
        pace.on_send(2, 1000, later(20));
        assert_eq!(pace.unanswered_since(), Some(later(10)));
        // An answer for the first moves the clock on, though the second
        // went out before it.
        pace.on_ack(1, later(500));
        assert_eq!(pace.unanswered_since(), Some(later(500)));
        // The same answer again says nothing new.
        pace.on_ack(1, later(900));
        assert_eq!(pace.unanswered_since(), Some(later(500)));
        pace.on_ack(2, later(950));
        assert_eq!(pace.unanswered_since(), None);
        // Sent after a long quiet spell: counted from when it went.
        pace.on_send(3, 1000, later(5000));
        assert_eq!(pace.unanswered_since(), Some(later(5000)));
    }

    #[test]
    fn before_any_acknowledgement_the_window_rules() {
        let mut pace = Pace::new(Instant::now());
        assert_eq!(pace.limit(500_000, 128 * 1024), 500_000);
        assert_eq!(pace.bitrate(2_000_000), 2_000_000);
    }

    #[test]
    fn sound_takes_its_share_before_video() {
        assert_eq!(less_audio(2_000_000, 0), 2_000_000);
        assert_eq!(less_audio(2_000_000, 120_000), 1_880_000);
        // Never below the least video goes at.
        assert_eq!(less_audio(350_000, 120_000), MIN_BITRATE as u32);
    }
}
