use std::time::{Duration, Instant};

use remote_core::SessionStats;

#[derive(Clone, Copy)]
pub struct ConnectionSample {
    pub wire: SessionStats,
    pub work: WorkSample,
    pub playback: Option<remote_audio::playout::PlaybackStats>,
    pub tick: u64,
}

#[derive(Clone, Copy)]
pub struct WorkSample {
    pub changed_hz: f64,
    pub snapshot_hz: f64,
    pub media_ms: Option<f64>,
    pub compose_ms: Option<f64>,
    pub snapshot_ms: Option<f64>,
    pub snapshot_mib_s: f64,
}

#[derive(Default)]
pub struct WorkMeter {
    updates: u32,
    changed: u32,
    snapshots: u32,
    bytes: u64,
    media: Duration,
    compose: Duration,
    snapshot: Duration,
}

impl WorkMeter {
    pub fn applied(&mut self, changed: bool, wall: Duration, media: Duration) {
        self.updates += 1;
        self.changed += u32::from(changed);
        self.media += media;
        self.compose += wall.saturating_sub(media);
    }

    pub fn snapshot(&mut self, duration: Duration, bytes: usize) {
        self.snapshots += 1;
        self.snapshot += duration;
        self.bytes += bytes as u64;
    }

    pub fn sample(&mut self, elapsed: Duration) -> WorkSample {
        let work = std::mem::take(self);
        let seconds = elapsed.as_secs_f64().max(0.001);
        WorkSample {
            changed_hz: f64::from(work.changed) / seconds,
            snapshot_hz: f64::from(work.snapshots) / seconds,
            media_ms: mean_ms(work.media, work.updates),
            compose_ms: mean_ms(work.compose, work.updates),
            snapshot_ms: mean_ms(work.snapshot, work.snapshots),
            snapshot_mib_s: work.bytes as f64 / (1024. * 1024. * seconds),
        }
    }
}

#[derive(Clone, Copy)]
pub struct PaintSample {
    pub hz: f64,
    pub submit_ms: Option<f64>,
    pub ready_to_paint_ms: Option<f64>,
    pub max_gap_ms: Option<f64>,
}

pub struct PaintMeter {
    sampled_at: Instant,
    last_sequence: Option<Instant>,
    last_paint: Option<Instant>,
    count: u32,
    submit: Duration,
    ready_to_paint: Duration,
    max_gap: Option<Duration>,
}

impl Default for PaintMeter {
    fn default() -> Self {
        Self {
            sampled_at: Instant::now(),
            last_sequence: None,
            last_paint: None,
            count: 0,
            submit: Duration::ZERO,
            ready_to_paint: Duration::ZERO,
            max_gap: None,
        }
    }
}

impl PaintMeter {
    pub fn painted(&mut self, ready: Instant, started: Instant, submit: Duration) {
        if self.last_sequence == Some(ready) {
            return;
        }
        self.last_sequence = Some(ready);
        if let Some(previous) = self.last_paint.replace(started) {
            let gap = started.saturating_duration_since(previous);
            self.max_gap = Some(self.max_gap.map_or(gap, |maximum| maximum.max(gap)));
        }
        self.count += 1;
        self.submit += submit;
        self.ready_to_paint += started.saturating_duration_since(ready);
    }

    pub fn sample(&mut self) -> PaintSample {
        let now = Instant::now();
        let elapsed = now.duration_since(std::mem::replace(&mut self.sampled_at, now));
        let count = std::mem::take(&mut self.count);
        PaintSample {
            hz: f64::from(count) / elapsed.as_secs_f64().max(0.001),
            submit_ms: mean_ms(std::mem::take(&mut self.submit), count),
            ready_to_paint_ms: mean_ms(std::mem::take(&mut self.ready_to_paint), count),
            max_gap_ms: self.max_gap.take().map(|gap| gap.as_secs_f64() * 1000.),
        }
    }
}

fn mean_ms(duration: Duration, count: u32) -> Option<f64> {
    (count != 0).then(|| duration.as_secs_f64() * 1000. / f64::from(count))
}
