use remote_audio::EldDecoder;
use remote_core::{AppleMediaTiming, AudioPacket, SessionEvent};
use remote_media_transport::{RtpPacket, SrtpReceiver};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, sync::mpsc, task::JoinHandle};

const HOLD: Duration = Duration::from_millis(25);
const MAX_UNITS: usize = 8;
struct Unit {
    timestamp: u32,
    bytes: Vec<u8>,
    received: Instant,
}

/// Receives authenticated bare AAC-ELD units using extended per-source RTP indices.
#[derive(Default)]
pub struct AppleAudioStream {
    units: BTreeMap<u64, Unit>,
    next: Option<u64>,
    last_timestamp: Option<u32>,
    ticks: u64,
    decoder: Option<EldDecoder>,
    retry_at: Option<Instant>,
    skipped: u32,
    errors: u32,
}
impl AppleAudioStream {
    pub fn push(&mut self, packet: RtpPacket<'_>, now: Instant) {
        if packet.payload_type != 101
            || packet.payload.is_empty()
            || packet.payload.len() > 8192
            || self.next.is_some_and(|n| packet.index < n)
            || self.units.len() >= MAX_UNITS
        {
            return;
        }
        self.units.entry(packet.index).or_insert_with(|| Unit {
            timestamp: packet.timestamp,
            bytes: packet.payload.to_vec(),
            received: now,
        });
    }
    fn deadline(&self) -> Option<Instant> {
        self.units.values().map(|u| u.received + HOLD).min()
    }
    pub fn pop(&mut self, now: Instant) -> Option<AudioPacket> {
        let (&first, _) = self.units.first_key_value()?;
        let expected = self.next.unwrap_or(first);
        if first > expected
            && self.units.len() < MAX_UNITS
            && self.deadline().is_some_and(|due| now < due)
        {
            return None;
        }
        let (index, unit) = self.units.pop_first()?;
        self.next = index.checked_add(1);
        let missing = index.saturating_sub(expected);
        self.skipped = self
            .skipped
            .saturating_add(missing.min(u32::MAX as u64) as u32);
        if let Some(last) = self.last_timestamp {
            let delta = unit.timestamp.wrapping_sub(last);
            if delta != 480 || missing != 0 {
                if let Some(d) = &mut self.decoder {
                    if d.reset().is_err() {
                        self.decoder = None;
                    }
                }
            }
            if delta as i32 > 0 {
                self.ticks += u64::from(delta);
            } else {
                self.ticks = 0;
            }
        }
        self.last_timestamp = Some(unit.timestamp);
        if self.decoder.is_none() {
            if self.retry_at.is_some_and(|due| now < due) {
                return None;
            }
            match EldDecoder::new() {
                Ok(d) => self.decoder = Some(d),
                Err(status) => {
                    self.errors += 1;
                    self.retry_at = Some(now + Duration::from_secs(2));
                    tracing::warn!(status, "CoreAudio could not open the AAC-ELD decoder");
                    return None;
                }
            }
        }
        match self.decoder.as_mut()?.decode(&unit.bytes) {
            Ok(pcm) => Some(AudioPacket {
                pcm,
                sample_rate: 48000,
                channels: 2,
                timestamp_ms: (self.ticks / 48) as u32,
            }),
            Err(_) => {
                self.errors += 1;
                self.decoder = None;
                None
            }
        }
    }
}

#[derive(Default)]
struct Counters {
    decoded: AtomicU32,
    missing: AtomicU32,
    errors: AtomicU32,
    drops: AtomicU32,
}

pub(super) struct Sound {
    task: JoinHandle<()>,
    counts: Arc<Counters>,
}

impl Sound {
    pub fn start(
        socket: Arc<UdpSocket>,
        master: &[u8; 46],
        events: mpsc::Sender<SessionEvent>,
        output: Option<Arc<dyn remote_core::AudioOutput>>,
    ) -> Self {
        let counts = Arc::new(Counters::default());
        let stats = counts.clone();
        let receiver = SrtpReceiver::discover(master);
        let task = tokio::spawn(receive(socket, receiver, events, stats, output));
        Self { task, counts }
    }

    pub fn sample(&self, sample: &mut AppleMediaTiming) {
        sample.audio_decoded = self.counts.decoded.swap(0, Ordering::Relaxed);
        sample.audio_missing = self.counts.missing.swap(0, Ordering::Relaxed);
        sample.audio_errors = self.counts.errors.swap(0, Ordering::Relaxed);
        sample.audio_queue_drops = self.counts.drops.swap(0, Ordering::Relaxed);
    }

    pub async fn stop(mut self) {
        self.task.abort();
        // Wait for the worker to release its socket before rebinding the fixed port.
        let _ = (&mut self.task).await;
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn receive(
    socket: Arc<UdpSocket>,
    mut receiver: SrtpReceiver,
    events: mpsc::Sender<SessionEvent>,
    stats: Arc<Counters>,
    output: Option<Arc<dyn remote_core::AudioOutput>>,
) {
    let mut playback = output.map(|out| out.open_stream());
    let mut buffer = vec![0; 65536];
    let mut stream = AppleAudioStream::default();
    loop {
        let packet = stream.pop(Instant::now());
        if stream.skipped != 0 {
            stats
                .missing
                .fetch_add(std::mem::take(&mut stream.skipped), Ordering::Relaxed);
        }
        if stream.errors != 0 {
            stats
                .errors
                .fetch_add(std::mem::take(&mut stream.errors), Ordering::Relaxed);
        }
        if let Some(packet) = packet {
            stats.decoded.fetch_add(1, Ordering::Relaxed);
            if let Some(sink) = &mut playback {
                sink(packet);
                continue;
            }
            // Give the viewer one audio period to finish a picture. Only the
            // audio task waits here; the RFB and video loops continue independently.
            match events
                .send_timeout(SessionEvent::Audio(packet), Duration::from_millis(10))
                .await
            {
                Ok(()) => {}
                Err(mpsc::error::SendTimeoutError::Timeout(_)) => {
                    stats.drops.fetch_add(1, Ordering::Relaxed);
                }
                Err(mpsc::error::SendTimeoutError::Closed(_)) => break,
            }
            continue;
        }
        let deadline = stream.deadline().map(tokio::time::Instant::from_std);
        let len = tokio::select! {
            biased;
            _ = super::live::wait_until(deadline) => continue,
            len = socket.recv(&mut buffer) => len,
        };
        let len = match len {
            Ok(n) => n,
            Err(error) => {
                tracing::debug!(%error, "Apple audio socket temporarily unavailable");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let data = &mut buffer[..len];
        if data.get(1).map(|p| p & 127) == Some(101) {
            if let Ok(packet) = receiver.open(data) {
                stream.push(packet, Instant::now());
            }
        }
    }
}
