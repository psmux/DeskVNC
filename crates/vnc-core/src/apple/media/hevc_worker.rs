//! Keep one ordered hardware decoder off the RFB and UDP receive loop.
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use remote_core::{DecodedRect, RectPayload};
use remote_video_hevc::{AccessUnit, DecodeError, Decoder};
use tokio::sync::mpsc;

use super::HevcStrip;
use crate::error::{Result, VncError};

struct Job {
    generation: u64,
    strip: HevcStrip,
    complete: bool,
}

pub(super) struct Picture {
    pub timestamp: u32,
    pub order: u16,
    pub time: Duration,
    pub complete: bool,
    pub update: std::result::Result<DecodedRect, DecodeError>,
}

pub(super) struct DecodeWorker {
    jobs: mpsc::Sender<Job>,
    pending: Option<Job>,
    pictures: mpsc::Receiver<(u64, Result<Picture>)>,
    generation: Arc<AtomicU64>,
}

impl DecodeWorker {
    pub fn new() -> Self {
        // Two groups of four compressed strips, plus two decoded strips in transit.
        let (jobs, mut queued) = mpsc::channel::<Job>(8);
        let (finished, pictures) = mpsc::channel(2);
        let generation = Arc::new(AtomicU64::default());
        let current = Arc::clone(&generation);
        tokio::task::spawn_blocking(move || {
            let mut decoder = None;
            while let Some(job) = queued.blocking_recv() {
                if job.generation != current.load(Ordering::Acquire) {
                    continue;
                }
                let picture = decode(&mut decoder, job.strip, job.complete);
                if finished.blocking_send((job.generation, picture)).is_err() {
                    break;
                }
            }
        });
        Self {
            jobs,
            pending: None,
            pictures,
            generation,
        }
    }

    pub fn invalidate(&mut self) {
        self.pending = None;
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn submit(&mut self, strip: HevcStrip, complete: bool) -> Result<bool> {
        let job = Job {
            generation: self.generation.load(Ordering::Acquire),
            strip,
            complete,
        };
        match self.jobs.try_send(job) {
            Ok(()) => Ok(true),
            Err(mpsc::error::TrySendError::Full(job)) => {
                self.pending = Some(job);
                Ok(false)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(worker_stopped()),
        }
    }

    pub fn backpressured(&self) -> bool {
        self.pending.is_some()
    }

    pub async fn receive(&mut self) -> Result<Option<Picture>> {
        let (generation, picture) = tokio::select! {
            biased;
            completed = self.pictures.recv() => completed.ok_or_else(worker_stopped)?,
            permit = self.jobs.reserve(), if self.pending.is_some() => {
                // reserve is cancel-safe. The picture stays owned here while
                // RFB input and control messages interrupt the outer select.
                permit.map_err(|_| worker_stopped())?.send(self.pending.take().expect("pending job"));
                return Ok(None);
            }
        };
        if generation == self.generation.load(Ordering::Acquire) {
            picture.map(Some)
        } else {
            Ok(None)
        }
    }
}

fn worker_stopped() -> VncError {
    VncError::AppleHevc("hardware decode worker stopped".into())
}

fn decode(decoder: &mut Option<Decoder>, strip: HevcStrip, complete: bool) -> Result<Picture> {
    let start = Instant::now();
    let unit = AccessUnit::parse(&strip.sample, (strip.rect.width, strip.coded_height))
        .map_err(|e| VncError::AppleHevc(e.to_string()))?;
    if strip.independent && !decoder.as_ref().is_some_and(|d| d.accepts(&unit)) {
        *decoder = Some(Decoder::new(&unit).map_err(|e| VncError::AppleHevc(e.to_string()))?);
    }
    let update = decoder
        .as_mut()
        .ok_or(DecodeError::Invalid)
        .and_then(|d| d.decode(&unit))
        .map(|mut pixels| {
            pixels.truncate(strip.rect.area() * 4);
            DecodedRect {
                rect: strip.rect,
                payload: RectPayload::Rgba(pixels),
            }
        });
    if update.is_err() {
        *decoder = None;
    }
    Ok(Picture {
        timestamp: strip.timestamp,
        order: strip.order,
        time: start.elapsed(),
        complete,
        update,
    })
}
