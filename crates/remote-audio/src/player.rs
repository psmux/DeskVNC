use std::{
    io,
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use crate::StereoOutput;

#[derive(Debug, Default)]
struct State {
    stopping: AtomicBool,
    worker_full: AtomicU32,
    ring_full: AtomicU32,
    unavailable: AtomicU32,
    returned: AtomicU32,
    late: AtomicU32,
    error: AtomicI32,
}

/// Nonblocking session-owned output. Device startup and disposal run off the viewer thread.
pub struct Player {
    tx: mpsc::SyncSender<(Vec<i16>, u32)>,
    state: Arc<State>,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaybackStats {
    pub dropped: u32,
    pub worker_full: u32,
    pub ring_full: u32,
    pub unavailable: u32,
    pub late: u32,
    pub returned: u32,
    pub device_error: i32,
}
impl Player {
    pub fn start() -> io::Result<Self> {
        Self::with_state(Arc::default())
    }
    fn with_state(state: Arc<State>) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(24);
        let worker = state.clone();
        thread::Builder::new()
            .name("DeskVNC stereo output".into())
            .spawn(move || run(rx, worker))?;
        Ok(Self { tx, state })
    }
    pub fn push(&self, pcm: Vec<i16>, timestamp_ms: u32) {
        match self.tx.try_send((pcm, timestamp_ms)) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                self.state.worker_full.fetch_add(1, Ordering::Relaxed);
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.state.unavailable.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    pub fn stats(&self) -> PlaybackStats {
        self.state.stats()
    }
}

impl State {
    fn stats(&self) -> PlaybackStats {
        let worker_full = self.worker_full.load(Ordering::Relaxed);
        let ring_full = self.ring_full.load(Ordering::Relaxed);
        let unavailable = self.unavailable.load(Ordering::Relaxed);
        let late = self.late.load(Ordering::Relaxed);
        PlaybackStats {
            dropped: worker_full
                .saturating_add(ring_full)
                .saturating_add(unavailable)
                .saturating_add(late),
            worker_full,
            ring_full,
            unavailable,
            late,
            returned: self.returned.load(Ordering::Relaxed),
            device_error: self.error.load(Ordering::Relaxed),
        }
    }
}

/// The viewer samples the most recent stream without owning its device.
/// A renegotiation or reconnect opens a fresh player with its own timeline.
#[derive(Debug, Default)]
pub struct MacAudioOutput {
    current: Mutex<Arc<State>>,
}
impl MacAudioOutput {
    pub fn stats(&self) -> PlaybackStats {
        self.current.lock().unwrap().stats()
    }
}
impl remote_core::AudioOutput for MacAudioOutput {
    fn open_stream(&self) -> Box<dyn FnMut(remote_core::AudioPacket) + Send> {
        let state = Arc::new(State::default());
        *self.current.lock().unwrap() = state.clone();
        match Player::with_state(state.clone()) {
            Ok(player) => Box::new(move |packet| {
                if packet.channels == 2
                    && packet.sample_rate == 48000
                    && packet.pcm.len() == crate::SAMPLES
                {
                    player.push(packet.pcm, packet.timestamp_ms);
                } else {
                    state.unavailable.fetch_add(1, Ordering::Relaxed);
                }
            }),
            Err(error) => {
                state
                    .error
                    .store(error.raw_os_error().unwrap_or(-1), Ordering::Relaxed);
                Box::new(move |_| {
                    state.unavailable.fetch_add(1, Ordering::Relaxed);
                })
            }
        }
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.state.stopping.store(true, Ordering::Release);
    }
}
fn run(rx: mpsc::Receiver<(Vec<i16>, u32)>, state: Arc<State>) {
    let mut retry = Instant::now();
    let mut output = match StereoOutput::new() {
        Ok(device) => Some(device),
        Err(status) => {
            state.error.store(status, Ordering::Relaxed);
            retry += Duration::from_secs(2);
            None
        }
    };
    let (mut previous_late, mut previous_returned) = (0u32, 0u32);
    loop {
        if let Some(device) = &output {
            state.late.store(
                previous_late.saturating_add(device.late_buffers()),
                Ordering::Relaxed,
            );
            state.returned.store(
                previous_returned.saturating_add(device.completed_buffers()),
                Ordering::Relaxed,
            );
        }
        let packet = rx.recv_timeout(Duration::from_millis(50));
        if state.stopping.load(Ordering::Acquire) {
            break;
        }
        let (pcm, time) = match packet {
            Ok(p) => p,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        };
        if output.is_none() && Instant::now() < retry {
            state.unavailable.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let result = match &mut output {
            Some(device) => device.play(&pcm, time),
            None => StereoOutput::new().and_then(|device| output.insert(device).play(&pcm, time)),
        };
        if matches!(result, Ok(false)) {
            state.ring_full.fetch_add(1, Ordering::Relaxed);
        }
        if let Err(status) = result {
            state.unavailable.fetch_add(1, Ordering::Relaxed);
            state.error.store(status, Ordering::Relaxed);
            retry = Instant::now() + Duration::from_secs(2);
            if let Some(device) = output.take() {
                previous_late = previous_late.saturating_add(device.late_buffers());
                previous_returned = previous_returned.saturating_add(device.completed_buffers());
                state.late.store(previous_late, Ordering::Relaxed);
                state.returned.store(previous_returned, Ordering::Relaxed);
            }
        } else {
            state.error.store(0, Ordering::Relaxed);
        }
    }
}
