//! Sound from the shared computer to the helper.
//!
//! The helper asks for sound with [`Message::Listen`](crate::wire::Message)
//! and the host sends it only while the helper listens and the person at the
//! computer allows it: a muted helper costs the host nothing, not even a
//! capture. Sound goes as QUIC datagrams, so a lost packet is concealed by
//! the decoder and never holds up the screen behind it, as it would on a
//! stream.
//!
//! What captures and encodes the sound, and what decodes and plays it, live
//! in the `boundary-audio` crate behind [`AudioCapture`] and [`AudioSink`].
//! This crate carries the packets and the clock they are stamped with, which
//! is the same clock video is stamped with, so the helper can line them up.
use anyhow::{Result, ensure};
use iroh::endpoint::Connection;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// The one sound codec: Opus, 48 kHz stereo.
pub const OPUS: &str = "opus";

/// One packet of encoded sound, from the capture.
pub struct Packet {
    /// Counts frames of sound, one a frame, including frames of silence that
    /// were never sent, so the helper knows how much time a gap stands for.
    pub seq: u32,
    /// When the first sample in it was captured.
    pub captured: Instant,
    pub data: Vec<u8>,
}

/// A running capture of what the computer plays, encoded.
pub trait AudioCapture: Send {
    /// The next packet, waiting at most `wait` for one. `None` when nothing
    /// came: silence is not sent at all.
    fn next(&mut self, wait: Duration) -> Result<Option<Packet>>;
    /// Bits a second it sends while sound plays, for the video to leave room.
    fn bitrate(&self) -> u32;
}

/// Starts a capture. Called when a helper unmutes, so it should be quick.
pub type AudioCaptures = Arc<dyn Fn() -> Result<Box<dyn AudioCapture>> + Send + Sync>;

static CAPTURES: OnceLock<AudioCaptures> = OnceLock::new();

/// Make this process able to send sound. Called once by an app that hosts
/// sessions; a host without it offers no sound, and helpers are told so.
pub fn set_capture(captures: AudioCaptures) {
    let _ = CAPTURES.set(captures);
}

pub(crate) fn captures() -> Option<AudioCaptures> {
    CAPTURES.get().cloned()
}

/// On the helper's side, what plays the sound that arrives.
pub trait AudioSink: Send + Sync {
    /// A packet, as it arrived. `captured` is microseconds on the host's
    /// session clock, the same clock [`crate::VideoUnit::captured`] uses.
    fn packet(&self, seq: u32, captured: u64, data: &[u8], arrived: Instant);
}

/// The session clock both sides read stamps on: microseconds since the host
/// began serving the session.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Clock(Instant);

impl Clock {
    pub(crate) fn new() -> Self {
        Self(Instant::now())
    }
    pub(crate) fn micros(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.0).as_micros() as u64
    }
}

/// What video needs from sound on the host: the clock to stamp pictures
/// with, whether the helper reads stamps, and how many bits sound is using.
#[derive(Clone)]
pub(crate) struct VideoSide {
    pub(crate) clock: Clock,
    /// Set once the helper has said anything about sound, which only a
    /// helper that reads stamped video does.
    pub(crate) stamp: Arc<AtomicBool>,
    pub(crate) bitrate: Arc<AtomicU32>,
}

impl VideoSide {
    pub(crate) fn new(clock: Clock) -> Self {
        Self {
            clock,
            stamp: Arc::new(AtomicBool::new(false)),
            bitrate: Arc::new(AtomicU32::new(0)),
        }
    }
}

/// Sound's part of a session, shared by [`crate::Session`] and the worker.
pub(crate) struct Link {
    /// Whether the helper listens. On the helper's side, set by the window;
    /// on the host's side, what the helper last said.
    pub(crate) listen: watch::Sender<bool>,
    /// On the host's side, whether the person lets the helper hear the
    /// computer, on unless they turn it off. On the helper's side, what the
    /// host said: `None` for a host that sends no sound.
    pub(crate) allowed: watch::Sender<bool>,
    pub(crate) offered: watch::Sender<Option<bool>>,
    /// On the host's side, whether sound is going out right now.
    pub(crate) sending: watch::Sender<bool>,
    /// On the helper's side, what plays it.
    pub(crate) sink: Mutex<Option<Arc<dyn AudioSink>>>,
    /// Bytes of sound sent or received, datagram payloads included.
    pub(crate) bytes: AtomicU64,
    pub(crate) packets: AtomicU64,
}

impl Link {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            listen: watch::channel(false).0,
            allowed: watch::channel(true).0,
            offered: watch::channel(None).0,
            sending: watch::channel(false).0,
            sink: Mutex::new(None),
            bytes: AtomicU64::new(0),
            packets: AtomicU64::new(0),
        })
    }
}

/// Bytes of sound a connection holds before it drops the oldest: about a
/// fifth of a second at the most sound sends, so a congested link loses old
/// sound rather than playing it late.
pub(crate) const SEND_BUFFER: usize = 4 * 1024;

/// First byte of every sound datagram, so a later kind of datagram can be
/// told apart and passed over by this version.
const KIND_OPUS: u8 = 0xA1;
/// kind u8 | seq u32 | captured u64 (microseconds, session clock) | Opus
const HEADER: usize = 13;

pub(crate) fn encode_datagram(seq: u32, captured: u64, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + data.len());
    out.push(KIND_OPUS);
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&captured.to_be_bytes());
    out.extend_from_slice(data);
    out
}

/// The sequence number, stamp and Opus packet in a datagram, or `None` for a
/// kind this version does not know.
pub(crate) fn decode_datagram(bytes: &[u8]) -> Result<Option<(u32, u64, &[u8])>> {
    if bytes.first() != Some(&KIND_OPUS) {
        return Ok(None);
    }
    ensure!(bytes.len() > HEADER, "Sound packet is cut short");
    let seq = u32::from_be_bytes(bytes[1..5].try_into()?);
    let captured = u64::from_be_bytes(bytes[5..13].try_into()?);
    Ok(Some((seq, captured, &bytes[HEADER..])))
}

/// How long a capture waits for a packet before looking at whether it should
/// still run.
const CAPTURE_WAIT: Duration = Duration::from_millis(50);

/// On the host's side: capture and send sound while the helper listens and
/// the person allows it, and nothing at all otherwise. Never ends on its own
/// unless the connection cannot carry datagrams.
pub(crate) async fn host(connection: &Connection, link: Arc<Link>, video: VideoSide) -> Result<()> {
    let Some(captures) = captures() else {
        return std::future::pending().await;
    };
    let mut listen = link.listen.subscribe();
    let mut allowed = link.allowed.subscribe();
    loop {
        let on = *listen.borrow_and_update() && *allowed.borrow_and_update();
        if !on {
            link.sending.send_replace(false);
            video.bitrate.store(0, Ordering::Relaxed);
            tokio::select! {
                changed = listen.changed() => changed?,
                changed = allowed.changed() => changed?,
            }
            continue;
        }
        if connection.max_datagram_size().is_none() {
            eprintln!("Sound not sent: this connection carries no datagrams");
            return std::future::pending().await;
        }
        // The capture runs on a thread of its own, sending as each packet is
        // made, and stops when told or when the session goes.
        let stop = Arc::new(AtomicBool::new(false));
        let asked = Instant::now();
        let thread = {
            let (captures, connection, link, video, stop) = (
                captures.clone(),
                connection.clone(),
                link.clone(),
                video.clone(),
                stop.clone(),
            );
            tokio::task::spawn_blocking(move || {
                run_capture(&captures, &connection, &link, &video, &stop, asked)
            })
        };
        link.sending.send_replace(true);
        let _stopping = StopOnDrop(stop.clone());
        let mut thread = std::pin::pin!(thread);
        let ended = loop {
            tokio::select! {
                changed = listen.changed() => changed?,
                changed = allowed.changed() => changed?,
                ended = &mut thread => break Some(ended),
            }
            if !(*listen.borrow() && *allowed.borrow()) {
                break None;
            }
        };
        stop.store(true, Ordering::Relaxed);
        link.sending.send_replace(false);
        video.bitrate.store(0, Ordering::Relaxed);
        match ended {
            // The capture failed, such as no output device. Sound is
            // optional: the session goes on, and the helper hears nothing
            // until it asks again.
            Some(Ok(Err(error))) => {
                eprintln!("Sound stopped: {error:#}");
                link.listen.send_replace(false);
            }
            Some(_) => {
                link.listen.send_replace(false);
            }
            None => {
                let _ = thread.await;
            }
        }
    }
}

/// Whether to say on standard error how long sound took to start, as
/// `BOUNDARY_STATS` does for screens.
fn stats_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("BOUNDARY_STATS").is_some())
}

struct StopOnDrop(Arc<AtomicBool>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn run_capture(
    captures: &AudioCaptures,
    connection: &Connection,
    link: &Link,
    video: &VideoSide,
    stop: &AtomicBool,
    asked: Instant,
) -> Result<()> {
    let mut capture = captures()?;
    video.bitrate.store(capture.bitrate(), Ordering::Relaxed);
    let mut first = true;
    if stats_on() {
        eprintln!("sound: capture open after {:?}", asked.elapsed());
    }
    while !stop.load(Ordering::Relaxed) {
        let Some(packet) = capture.next(CAPTURE_WAIT)? else {
            continue;
        };
        let datagram = encode_datagram(
            packet.seq,
            video.clock.micros(packet.captured),
            &packet.data,
        );
        let length = datagram.len() as u64;
        match connection.send_datagram(datagram.into()) {
            Ok(()) => {}
            Err(iroh::endpoint::SendDatagramError::ConnectionLost(_)) => return Ok(()),
            Err(error) => anyhow::bail!("Cannot send sound: {error}"),
        }
        if first && stats_on() {
            eprintln!(
                "sound: first packet sent {:?} after unmute",
                asked.elapsed()
            );
        }
        first = false;
        link.bytes.fetch_add(length, Ordering::Relaxed);
        link.packets.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

/// On the helper's side: hand every sound datagram to whatever plays it.
pub(crate) async fn receive(connection: &Connection, link: &Link) -> Result<()> {
    loop {
        let datagram = connection.read_datagram().await?;
        let arrived = Instant::now();
        let Some((seq, captured, data)) = decode_datagram(&datagram)? else {
            continue;
        };
        link.bytes
            .fetch_add(datagram.len() as u64, Ordering::Relaxed);
        link.packets.fetch_add(1, Ordering::Relaxed);
        // Sound that arrives after the helper muted is dropped here.
        if !*link.listen.borrow() {
            continue;
        }
        let sink = link.sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(sink) = sink {
            sink.packet(seq, captured, data, arrived);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datagrams_round_trip_and_unknown_kinds_pass() {
        let bytes = encode_datagram(7, 123_456, &[1, 2, 3]);
        assert_eq!(bytes.len(), HEADER + 3);
        let (seq, captured, data) = decode_datagram(&bytes).unwrap().unwrap();
        assert_eq!((seq, captured, data), (7, 123_456, &[1u8, 2, 3][..]));
        assert!(decode_datagram(&[0x00, 1, 2]).unwrap().is_none());
        assert!(decode_datagram(&bytes[..HEADER]).is_err());
    }

    #[test]
    fn the_clock_counts_from_its_start() {
        let clock = Clock::new();
        let later = clock.0 + Duration::from_millis(15);
        assert_eq!(clock.micros(later), 15_000);
        assert_eq!(clock.micros(clock.0 - Duration::from_millis(1)), 0);
    }
}
