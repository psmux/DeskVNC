//! Playing a session's sound on this computer's speakers.
//!
//! Packets go into the [`Jitter`] buffer as they arrive; the speaker's own
//! callback takes a frame from it whenever it needs more, so the only delay
//! added on this side is the buffer's target and the device's own buffer.
//!
//! Sound is the clock. Video is not held back for it: a picture held for
//! sound is a click answered later, and Boundary's video usually arrives
//! after its sound anyway. Instead the buffer's floor follows how far video
//! lags, up to 80 ms, so sound waits for its picture.
use crate::{
    CHANNELS, FRAME, FRAME_MICROS, SAMPLE_RATE,
    codec::Decoder,
    jitter::{Counts, Jitter},
    resample,
};
use anyhow::{Context, Result, anyhow, bail};
use boundary_session::audio::AudioSink;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What a picture takes from arriving to being on screen in the window:
/// decoding with WebCodecs and the next paint. An estimate, the same for
/// every session.
const VIDEO_SHOWN_US: f64 = 12_000.0;
/// How far the fastest path's estimate rises a packet, so a drift between
/// the two clocks, or a route that got slower for good, is followed: 100
/// packets a second make this 0.2 ms a second.
const BASELINE_LEAK_US: i64 = 2;

/// What the player measured, for logs and the bench.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub counts: Counts,
    /// Frames the buffer aims to hold, in milliseconds.
    pub target_ms: f32,
    /// What the output device adds, in milliseconds.
    pub device_ms: f32,
    /// How long sound waits on this side beyond the fastest any packet came:
    /// jitter buffer, device and any queue on the network, in milliseconds.
    /// Sound out to speaker is this plus the one way trip (about half the
    /// round trip) plus the capture and encoding on the host.
    pub delay_ms: f32,
    /// How long video waits beyond the fastest sound packet, until shown.
    pub video_ms: Option<f32>,
    /// Sound minus picture: positive when sound comes after its picture.
    pub av_offset_ms: Option<f32>,
    /// Callbacks that found nothing to play while playing.
    pub underruns: u64,
    /// When the first packet arrived, and when the first sound that is not
    /// silence reaches the speaker.
    pub first_packet: Option<Instant>,
    pub first_sound: Option<Instant>,
}

struct State {
    jitter: Jitter,
    decoder: Decoder,
    /// Sound for the device, at its rate and channels.
    queue: VecDeque<f32>,
    resampler: resample::Resampler,
    rate: u32,
    channels: usize,
    epoch: Instant,
    /// The least of arrival less stamp over the packets, in microseconds:
    /// the fastest path, with the two clocks' difference in it.
    baseline: Option<i64>,
    video_us: Option<f64>,
    /// Whether sound waits for its pictures, within the buffer's 80 ms.
    lip_sync: bool,
    delay_us: Option<f64>,
    device_us: f64,
    underruns: u64,
    decoded: Vec<f32>,
    stereo: Vec<f32>,
    first_packet: Option<Instant>,
    first_sound: Option<Instant>,
}

impl State {
    fn new(rate: u32, channels: usize) -> Result<Self> {
        Ok(Self {
            jitter: Jitter::new(),
            decoder: Decoder::new()?,
            queue: VecDeque::new(),
            resampler: resample::Resampler::new(SAMPLE_RATE, rate),
            rate,
            channels,
            epoch: Instant::now(),
            baseline: None,
            video_us: None,
            lip_sync: true,
            delay_us: None,
            device_us: 0.0,
            underruns: 0,
            decoded: Vec::new(),
            stereo: Vec::new(),
            first_packet: None,
            first_sound: None,
        })
    }

    fn local_us(&self, at: Instant) -> i64 {
        at.saturating_duration_since(self.epoch).as_micros() as i64
    }

    fn note_arrival(&mut self, captured: u64, arrived: Instant) -> i64 {
        let offset = self.local_us(arrived) - captured as i64;
        let baseline = match self.baseline {
            Some(b) => (b + BASELINE_LEAK_US).min(offset),
            None => offset,
        };
        self.baseline = Some(baseline);
        offset - baseline
    }

    /// Fill the device's buffer of `samples`, which plays `device_us` from
    /// now.
    fn fill(&mut self, out: &mut [f32], device_us: f64) {
        self.device_us = device_us;
        let instant = Instant::now();
        let now = self.local_us(instant);
        while self.queue.len() < out.len() {
            let waiting_us =
                (self.queue.len() / self.channels.max(1)) as f64 * 1e6 / self.rate as f64;
            let mut decoded = std::mem::take(&mut self.decoded);
            decoded.resize(FRAME * CHANNELS, 0.0);
            let decoder = &mut self.decoder;
            let played = self.jitter.pop(|source| {
                let real = !matches!(source, crate::codec::Source::Silence);
                decoder.decode(source, &mut decoded);
                real
            });
            if played && let (Some(stamp), Some(baseline)) = (self.jitter.playing(), self.baseline)
            {
                // When this frame reaches the speaker, against when it would
                // have on the fastest path.
                let delay =
                    (now as f64 + waiting_us + device_us) - (stamp as f64 + baseline as f64);
                self.delay_us = Some(match self.delay_us {
                    Some(d) => d + (delay - d) * 0.05,
                    None => delay,
                });
            }
            if played && self.first_sound.is_none() && !crate::frames::silent(&decoded) {
                self.first_sound =
                    Some(instant + Duration::from_micros((waiting_us + device_us) as u64));
            }
            self.stereo.clear();
            self.resampler.process(&decoded, &mut self.stereo);
            self.decoded = decoded;
            let start = self.queue.len();
            let mut spread = Vec::with_capacity(self.stereo.len() / 2 * self.channels);
            resample::from_stereo(&self.stereo, self.channels, &mut spread);
            self.queue.extend(spread);
            if self.queue.len() == start {
                break;
            }
        }
        let n = out.len().min(self.queue.len());
        for (slot, sample) in out.iter_mut().zip(self.queue.drain(..n)) {
            *slot = sample;
        }
        if n < out.len() {
            self.underruns += 1;
            out[n..].fill(0.0);
        }
    }

    fn stats(&self) -> Stats {
        let video = self.video_us.map(|v| v + VIDEO_SHOWN_US);
        Stats {
            counts: self.jitter.counts(),
            target_ms: (self.jitter.target() as u64 * FRAME_MICROS) as f32 / 1000.0,
            device_ms: (self.device_us / 1000.0) as f32,
            delay_ms: self.delay_us.map_or(0.0, |d| (d / 1000.0) as f32),
            video_ms: video.map(|v| (v / 1000.0) as f32),
            av_offset_ms: match (self.delay_us, video) {
                (Some(a), Some(v)) => Some(((a - v) / 1000.0) as f32),
                _ => None,
            },
            underruns: self.underruns,
            first_packet: self.first_packet,
            first_sound: self.first_sound,
        }
    }
}

/// Plays one session's sound until dropped.
pub struct Player {
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    /// Whether the device should be stopped, as while the session is muted.
    paused: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Player {
    /// Open the default output device. Takes some tens of milliseconds, so
    /// it is done as a helper unmutes, while the host starts capturing.
    pub fn open() -> Result<Self> {
        Self::open_with(false)
    }

    /// A player that decodes and keeps time like a speaker but plays
    /// nothing, for measuring on a machine with no sound output.
    pub fn open_silent() -> Result<Self> {
        Self::open_with(true)
    }

    fn open_with(silent: bool) -> Result<Self> {
        let (opened_tx, opened) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        // cpal's stream stays on the thread that made it.
        let thread = std::thread::Builder::new()
            .name("boundary sound playback".into())
            .spawn({
                let (stop, paused) = (stop.clone(), paused.clone());
                move || {
                    if silent {
                        let state = match State::new(SAMPLE_RATE, CHANNELS) {
                            Ok(state) => Arc::new(Mutex::new(state)),
                            Err(error) => {
                                let _ = opened_tx.send(Err(format!("{error:#}")));
                                return;
                            }
                        };
                        let _ = opened_tx.send(Ok(state.clone()));
                        // A speaker that asks for a frame every 10 ms.
                        let mut buffer = vec![0.0; FRAME * CHANNELS];
                        let start = Instant::now();
                        let mut n = 0u32;
                        while !stop.load(Ordering::Relaxed) {
                            state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .fill(&mut buffer, 0.0);
                            n += 1;
                            let next = start + Duration::from_micros(FRAME_MICROS) * n;
                            std::thread::sleep(next.saturating_duration_since(Instant::now()));
                        }
                        return;
                    }
                    let stream = match open_stream() {
                        Ok((stream, state)) => {
                            let _ = opened_tx.send(Ok(state));
                            stream
                        }
                        Err(error) => {
                            let _ = opened_tx.send(Err(format!("{error:#}")));
                            return;
                        }
                    };
                    let mut stopped = false;
                    while !stop.load(Ordering::Relaxed) {
                        let pause = paused.load(Ordering::Relaxed);
                        if pause != stopped {
                            stopped = pause;
                            let _ = if pause { stream.pause() } else { stream.play() };
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    drop(stream);
                }
            })?;
        let state = opened
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| anyhow!("The sound output did not open"))?
            .map_err(anyhow::Error::msg)?;
        Ok(Self {
            state,
            stop,
            paused,
            thread: Some(thread),
        })
    }

    /// Stop the device while the session is muted, keeping it open so that
    /// unmuting again is quick: opening a device took 200 ms on a Mac.
    pub fn pause(&self) {
        self.paused.store(true, Ordering::Relaxed);
    }

    /// Play again after [`Player::pause`], from an empty buffer: the
    /// computer starts counting its packets again.
    pub fn resume(&self) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.jitter = Jitter::new();
            state.queue.clear();
            state.first_packet = None;
            state.first_sound = None;
        }
        self.paused.store(false, Ordering::Relaxed);
    }

    /// A picture arrived, taken at `captured` on the host's session clock.
    /// Moves the buffer's floor so sound waits for its pictures.
    pub fn video(&self, captured: u64, arrived: Instant) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.baseline.is_none() {
            return;
        }
        let local = state.local_us(arrived) - captured as i64;
        let lag = (local - state.baseline.unwrap_or(local)).max(0) as f64;
        let smooth = match state.video_us {
            Some(v) => v + (lag - v) * 0.1,
            None => lag,
        };
        state.video_us = Some(smooth);
        // Hold sound as long as the picture takes, less what the device
        // already holds it for.
        let wait = smooth + VIDEO_SHOWN_US - state.device_us;
        let frames = (wait / FRAME_MICROS as f64).round().max(0.0) as usize;
        if state.lip_sync {
            state.jitter.set_floor(frames);
        }
    }

    /// Whether sound waits for its pictures (on unless turned off). Off,
    /// sound plays as early as the network allows and pictures that lag
    /// show it.
    pub fn set_lip_sync(&self, on: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.lip_sync = on;
        if !on {
            state.jitter.set_floor(0);
        }
    }

    pub fn stats(&self) -> Stats {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).stats()
    }
}

impl AudioSink for Player {
    fn packet(&self, seq: u32, captured: u64, data: &[u8], arrived: Instant) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.first_packet.get_or_insert(arrived);
        state.note_arrival(captured, arrived);
        state.jitter.push(seq, captured, data);
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn open_stream() -> Result<(cpal::Stream, Arc<Mutex<State>>)> {
    let device = cpal::default_host()
        .default_output_device()
        .context("This computer has no sound output")?;
    let supported = device
        .default_output_config()
        .context("Cannot read the sound output's format")?;
    let format = supported.sample_format();
    let mut config = supported.config();
    let state = Arc::new(Mutex::new(State::new(
        config.sample_rate,
        config.channels as usize,
    )?));
    // A device buffer of one frame: the least delay the device allows.
    config.buffer_size = cpal::BufferSize::Fixed(config.sample_rate / 100);
    let stream = build_any(&device, &config, format, state.clone()).or_else(|_| {
        config.buffer_size = cpal::BufferSize::Default;
        build_any(&device, &config, format, state.clone())
    })?;
    stream.play().context("Cannot start playing sound")?;
    Ok((stream, state))
}

fn build_any(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    format: cpal::SampleFormat,
    state: Arc<Mutex<State>>,
) -> Result<cpal::Stream> {
    match format {
        cpal::SampleFormat::F32 => build::<f32>(device, config, state),
        cpal::SampleFormat::I16 => build::<i16>(device, config, state),
        cpal::SampleFormat::I32 => build::<i32>(device, config, state),
        other => bail!("Sound output format {other} is not supported"),
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    state: Arc<Mutex<State>>,
) -> Result<cpal::Stream>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let mut buffer: Vec<f32> = Vec::new();
    device
        .build_output_stream::<T, _, _>(
            *config,
            move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
                let stamp = info.timestamp();
                let device_us = stamp
                    .playback
                    .saturating_duration_since(stamp.callback)
                    .as_micros() as f64;
                buffer.resize(out.len(), 0.0);
                state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .fill(&mut buffer, device_us);
                for (slot, sample) in out.iter_mut().zip(&buffer) {
                    *slot = T::from_sample_(*sample);
                }
            },
            |error: cpal::Error| {
                if !matches!(
                    error.kind(),
                    cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::Xrun
                ) {
                    eprintln!("Sound playback: {error}");
                }
            },
            Some(Duration::from_secs(3)),
        )
        .context("Cannot play sound on this computer")
}
