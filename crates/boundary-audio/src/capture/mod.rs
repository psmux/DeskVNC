//! Capture of what the computer plays, as Opus packets for
//! `boundary-session`.
//!
//! The platform part delivers [`Chunk`]s of whatever rate and channels the
//! device has on a channel; this part cuts them into frames, leaves out the
//! silent ones and encodes the rest, on the session's capture thread.
use crate::{
    FRAME_MICROS,
    codec::Encoder,
    frames::{self, Chunk, Framer},
};
use anyhow::{Result, bail};
use boundary_session::audio::{AudioCapture, Packet};
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod sck;
#[cfg(windows)]
mod wasapi;
#[cfg(target_os = "macos")]
use sck as platform;
#[cfg(windows)]
use wasapi as platform;

/// Chunks the device may get ahead of the encoder by, about a second,
/// after which the newest are dropped.
const QUEUE: usize = 100;
/// A pause in what the device delivers longer than this is a gap in the
/// sound, not jitter in its delivery.
const GAP: Duration = Duration::from_millis(40);

/// Where chunks go, for the platform part.
pub(crate) type Chunks = SyncSender<Chunk>;

pub(crate) struct Capture {
    chunks: Receiver<Chunk>,
    source: platform::Source,
    framer: Framer,
    encoder: Encoder,
    /// The sequence number of the next frame.
    seq: u32,
    /// When the sound delivered so far ends, to see gaps by.
    until: Option<Instant>,
    ready: VecDeque<Packet>,
}

pub(crate) fn open() -> Result<Capture> {
    let (tx, chunks) = sync_channel(QUEUE);
    let source = platform::Source::open(tx)?;
    Ok(Capture {
        chunks,
        source,
        framer: Framer::new(),
        encoder: Encoder::new()?,
        seq: 0,
        until: None,
        ready: VecDeque::new(),
    })
}

impl Capture {
    fn take(&mut self, chunk: Chunk) -> Result<()> {
        let length = Duration::from_micros(
            (chunk.samples.len() / chunk.channels.max(1)) as u64 * 1_000_000
                / chunk.rate.max(1) as u64,
        );
        if let Some(until) = self.until
            && chunk.at > until + GAP
        {
            // The device stopped delivering for a while, as WASAPI loopback
            // does while nothing plays. The frames numbered for the gap are
            // never sent, so the helper sees time pass.
            let gap = chunk.at.duration_since(until).as_micros() as u64 / FRAME_MICROS;
            self.seq = self.seq.wrapping_add(gap as u32);
            self.framer.clear();
        }
        self.until = Some(chunk.at + length);
        self.framer.push(chunk);
        while let Some(frame) = self.framer.frame() {
            let seq = self.seq;
            self.seq = self.seq.wrapping_add(1);
            if frames::silent(&frame.samples) {
                continue;
            }
            let data = self.encoder.encode(&frame.samples)?;
            // Opus's own silence, a byte or two: nothing to send.
            if data.len() <= 2 {
                continue;
            }
            self.ready.push_back(Packet {
                seq,
                captured: frame.at,
                data,
            });
        }
        Ok(())
    }
}

impl AudioCapture for Capture {
    fn next(&mut self, wait: Duration) -> Result<Option<Packet>> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(packet) = self.ready.pop_front() {
                return Ok(Some(packet));
            }
            match self
                .chunks
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(chunk) => self.take(chunk)?,
                Err(RecvTimeoutError::Timeout) => {
                    self.source.check()?;
                    return Ok(None);
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.source.check()?;
                    bail!("Sound capture stopped");
                }
            }
        }
    }

    fn bitrate(&self) -> u32 {
        crate::codec::wire_bitrate()
    }
}
