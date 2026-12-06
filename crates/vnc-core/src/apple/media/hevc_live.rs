use std::time::{Duration, Instant};

use super::hevc_worker::DecodeWorker;
use remote_core::{AppleMediaTiming, DecodedRect};
use remote_media_transport::SrtpReceiver;

use super::{HevcStrips, MediaAgreement};
use crate::error::Result;

pub(super) struct HevcVideo {
    receivers: [SrtpReceiver; 4],
    strips: HevcStrips,
    worker: DecodeWorker,
    displayed: bool,
    pending_ack: Option<u16>,
    last_request: Option<Instant>,
    waiting: Option<Instant>,
    last_picture: Option<Instant>,
    timing: AppleMediaTiming,
}

impl HevcVideo {
    pub fn new(answer: &MediaAgreement) -> Self {
        Self {
            receivers: std::array::from_fn(|_| {
                SrtpReceiver::discover(answer.video.receive_master())
            }),
            strips: HevcStrips::new(answer.backing_size),
            worker: DecodeWorker::new(),
            displayed: false,
            pending_ack: None,
            last_request: None,
            waiting: None,
            last_picture: None,
            timing: Default::default(),
        }
    }

    pub fn complete_display(&self) -> bool {
        self.displayed
    }

    pub fn first_source(&self) -> Option<u32> {
        self.strips.first_source()
    }

    pub fn refresh(&mut self) {
        self.worker.invalidate();
        self.displayed = false;
        self.strips.discard();
        self.waiting.get_or_insert_with(Instant::now);
    }

    pub fn request(&mut self, periodic: bool) -> Option<u32> {
        let ssrc = self.strips.first_source()?;
        if !self.strips.needs_keyframe()
            || (!periodic && self.waiting.is_none())
            || self
                .last_request
                .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
        {
            return None;
        }
        self.waiting.get_or_insert_with(Instant::now);
        self.last_request = Some(Instant::now());
        self.timing.keyframe_requests += 1;
        Some(ssrc)
    }

    pub fn take_ack(&mut self, ssrc: u32) -> Option<[u8; 16]> {
        // AVConference RTCP APP name 5. For strips the identifier is DON.
        let order = self.pending_ack.take()?;
        let mut bytes = [0x80, 204, 0, 3, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0];
        bytes[4..8].copy_from_slice(&ssrc.to_be_bytes());
        bytes[12..].copy_from_slice(&u32::from(order).to_be_bytes());
        Some(bytes)
    }

    pub fn sample(&mut self) -> AppleMediaTiming {
        let mut sample = std::mem::take(&mut self.timing);
        sample.hevc = true;
        (sample.hevc_reordered_packets, sample.hevc_reorder_failures) =
            self.strips.take_reorder_counts();
        if let Some(wait) = self.waiting {
            sample.max_keyframe_wait_ms = Some(
                sample
                    .max_keyframe_wait_ms
                    .unwrap_or_default()
                    .max(wait.elapsed().as_secs_f32() * 1000.),
            );
        }
        sample
    }

    pub fn receive(
        &mut self,
        data: &mut [u8],
        rate: &mut super::AppleRateFeedback,
        elapsed: Duration,
    ) -> Result<bool> {
        let Some(ssrc) = data.get(8..12) else {
            return Ok(false);
        };
        let source = u32::from_be_bytes(ssrc.try_into().unwrap());
        // Unauthenticated sources cannot claim a slot. The replay counter for
        // each authenticated strip survives decoder resets until a new offer.
        let index = self
            .receivers
            .iter()
            .position(|r| r.source() == Some(source))
            .or_else(|| self.receivers.iter().position(|r| r.source().is_none()));
        let Some(index) = index else { return Ok(false) };
        let Ok(packet) = self.receivers[index].open(data) else {
            return Ok(false);
        };
        let timestamp = packet.timestamp;
        rate.received(timestamp, elapsed);
        let synced = !self.strips.needs_keyframe();
        let strip = self.strips.push(source, packet);
        self.submit(strip, synced)?;
        Ok(true)
    }

    pub fn backpressured(&self) -> bool {
        self.worker.backpressured()
    }

    pub fn reorder_deadline(&self) -> Option<Instant> {
        if self.backpressured() {
            None
        } else {
            self.strips.reorder_deadline()
        }
    }

    pub fn drain(&mut self) -> Result<bool> {
        let synced = !self.strips.needs_keyframe();
        let strip = self.strips.poll_ready(Instant::now());
        let advanced = matches!(strip, Ok(Some(_)));
        self.submit(strip, synced)?;
        Ok(advanced)
    }

    fn submit(
        &mut self,
        strip: std::result::Result<Option<super::HevcStrip>, remote_video_hevc::DecodeError>,
        synced: bool,
    ) -> Result<()> {
        let strip = match strip {
            Ok(Some(strip)) => strip,
            Ok(None) => {
                if synced && self.strips.needs_keyframe() {
                    self.refresh();
                }
                return Ok(());
            }
            Err(_) => {
                self.refresh();
                return Ok(());
            }
        };
        if strip.independent {
            self.worker.invalidate();
            self.displayed = false;
        }
        if !self.worker.submit(strip, self.strips.complete_display())? {
            self.timing.hevc_decode_queue_waits += 1;
        }
        Ok(())
    }

    pub async fn decoded(&mut self) -> Result<Option<(u32, DecodedRect)>> {
        let Some(picture) = self.worker.receive().await? else {
            return Ok(None);
        };
        let update = match picture.update {
            Ok(rect) => rect,
            Err(error) => {
                tracing::warn!(%error, "Apple HEVC decoder requested an independent picture");
                self.refresh();
                return Ok(None);
            }
        };
        self.timing.hevc_decode_max_ms = self
            .timing
            .hevc_decode_max_ms
            .max(picture.time.as_secs_f32() * 1000.);
        self.pending_ack = Some(picture.order);
        self.displayed = picture.complete;
        let now = Instant::now();
        if let Some(last) = self.last_picture.replace(now) {
            self.timing.max_picture_gap_ms = Some(
                self.timing
                    .max_picture_gap_ms
                    .unwrap_or_default()
                    .max((now - last).as_secs_f32() * 1000.),
            );
        }
        if self.displayed {
            if let Some(wait) = self.waiting.take() {
                self.timing.max_keyframe_wait_ms = Some(
                    self.timing
                        .max_keyframe_wait_ms
                        .unwrap_or_default()
                        .max((now - wait).as_secs_f32() * 1000.),
                );
            }
        }
        Ok(Some((picture.timestamp, update)))
    }
}
