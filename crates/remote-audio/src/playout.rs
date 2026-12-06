#![forbid(unsafe_code)]
//! Stereo 48 kHz PCM playout, independent of the video presentation clock.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use remote_core::events::AudioPacket;
use std::{
    collections::VecDeque,
    sync::{
        mpsc::{sync_channel, SyncSender},
        Arc,
    },
};

const CHANNELS: usize = 2;
const FRAMES_PER_MS: usize = 48;
const PREFILL: usize = 30 * FRAMES_PER_MS;
const CAPACITY: usize = 160 * FRAMES_PER_MS;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputState {
    #[default]
    Waiting,
    Buffering,
    Playing,
    Unavailable,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct PlaybackStats {
    pub state: OutputState,
    pub queued_frames: usize,
    pub reserve_frames: usize,
    pub rendered_frames: u64,
    /// Highest absolute PCM sample sent to the device since the last snapshot.
    pub peak: u16,
    pub underruns: u64,
    pub discarded_frames: u64,
    pub device_errors: u64,
}

/// Bounded buffer shared by the PCM producer and the device callback.
/// Counts frames per channel. Discards and restarts keep stereo pairs aligned.
pub struct Playout {
    samples: VecDeque<i16>,
    stats: PlaybackStats,
    reserve: usize,
}

impl Default for Playout {
    fn default() -> Self {
        Self {
            samples: VecDeque::with_capacity(CAPACITY * CHANNELS),
            stats: PlaybackStats::default(),
            reserve: PREFILL,
        }
    }
}

impl Playout {
    pub fn stats(&self) -> PlaybackStats {
        PlaybackStats {
            queued_frames: self.samples.len() / CHANNELS,
            reserve_frames: self.reserve,
            ..self.stats
        }
    }

    pub fn push(&mut self, pcm: &[i16]) {
        if pcm.is_empty() || !pcm.len().is_multiple_of(CHANNELS) {
            return;
        }
        let limit = CAPACITY * CHANNELS;
        let excess = (self.samples.len() + pcm.len()).saturating_sub(limit);
        self.stats.discarded_frames += (excess / CHANNELS) as u64;
        let old = excess.min(self.samples.len());
        self.samples.drain(..old);
        self.samples.extend(&pcm[excess - old..]);
        if self.stats.state == OutputState::Waiting {
            self.stats.state = OutputState::Buffering;
        }
    }

    pub fn render(&mut self, output: &mut [f32]) {
        output.fill(0.);
        let frames = output.len() / CHANNELS;
        if frames == 0 {
            return;
        }
        if self.stats.state != OutputState::Playing {
            if self.stats.state != OutputState::Buffering
                || self.samples.len() / CHANNELS < self.reserve.max(frames).min(CAPACITY)
            {
                return;
            }
            self.stats.state = OutputState::Playing;
        }
        let available = (self.samples.len() / CHANNELS).min(frames);
        for (dst, src) in output
            .iter_mut()
            .zip(self.samples.drain(..available * CHANNELS))
        {
            self.stats.peak = self.stats.peak.max(src.unsigned_abs());
            *dst = f32::from(src) / 32768.;
        }
        self.stats.rendered_frames += available as u64;
        if available < frames {
            self.stats.underruns += 1;
            // Keep the low startup delay on stable links. Following a gap,
            // retain another 15 ms of headroom before resuming the device.
            self.reserve = (self.reserve + 15 * FRAMES_PER_MS).min(100 * FRAMES_PER_MS);
            self.stats.state = OutputState::Buffering;
        }
    }
}

pub struct Playback {
    pub sender: SyncSender<AudioPacket>,
    shared: Arc<Mutex<Playout>>,
}

impl Playback {
    pub fn start() -> Self {
        // At the negotiated 5 ms, this covers 120 ms of device startup.
        let (sender, receiver) = sync_channel::<AudioPacket>(24);
        let shared = Arc::new(Mutex::new(Playout::default()));
        let worker = shared.clone();
        std::thread::spawn(move || {
            let mut stream = None;
            for packet in receiver {
                if packet.channels != 2 || packet.sample_rate != 48_000 {
                    continue;
                }
                worker.lock().push(&packet.pcm);
                if stream.is_none() {
                    match open_output(&worker) {
                        Ok(device) => stream = Some(device),
                        Err(error) => {
                            let mut queue = worker.lock();
                            queue.stats.state = OutputState::Unavailable;
                            queue.stats.device_errors += 1;
                            eprintln!("Audio output unavailable: {error}");
                            break;
                        }
                    }
                }
            }
        });
        Self { sender, shared }
    }

    pub fn sample(&self) -> PlaybackStats {
        let mut playout = self.shared.lock();
        let snapshot = playout.stats();
        playout.stats.peak = 0;
        snapshot
    }
}

fn open_output(shared: &Arc<Mutex<Playout>>) -> Result<cpal::Stream, cpal::Error> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable))?;
    let config = cpal::StreamConfig {
        channels: 2,
        sample_rate: 48_000,
        buffer_size: cpal::BufferSize::Default,
    };
    let render = shared.clone();
    let status = shared.clone();
    let stream = device.build_output_stream(
        config,
        move |out: &mut [f32], _| render.lock().render(out),
        move |error| {
            let mut queue = status.lock();
            match error.kind() {
                cpal::ErrorKind::DeviceChanged => return,
                cpal::ErrorKind::StreamInvalidated | cpal::ErrorKind::DeviceNotAvailable => {
                    queue.stats.state = OutputState::Unavailable
                }
                _ => {}
            }
            queue.stats.device_errors += 1;
        },
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
