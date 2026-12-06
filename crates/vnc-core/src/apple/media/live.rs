//! The media sockets follow the addresses of the authenticated TCP connection.
//! Keep them bound from before the offer until the RFB session ends.
use std::{future::pending, net::SocketAddr, time::Duration};

use remote_core::DecodedRect;
use remote_media_transport::{SrtcpSender, SrtpReceiver};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    net::UdpSocket,
    time::Instant,
};

use super::{
    AppleH264Stream, AppleRateFeedback, AppleVideoLiveness, MediaAgreement, MediaLeg, MediaSetup,
    VideoHealth,
};
use crate::{
    error::{Result, VncError},
    proto::pseudo::PseudoRect,
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct MediaRoute {
    pub local: SocketAddr,
    pub peer: SocketAddr,
}

impl MediaRoute {
    fn bind(&self, port: u16) -> std::io::Result<UdpSocket> {
        let mut local = self.local;
        let mut peer = self.peer;
        local.set_port(port);
        peer.set_port(port);
        let socket = Socket::new(Domain::for_address(local), Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_recv_buffer_size(4 * 1024 * 1024)?;
        socket.bind(&local.into())?;
        socket.connect(&peer.into())?;
        socket.set_nonblocking(true)?;
        UdpSocket::from_std(socket.into())
    }
}

fn udp_unavailable(error: std::io::Error) -> VncError {
    VncError::AppleMediaUnavailable(format!("Apple media UDP is unavailable ({error})."))
}

struct Sockets {
    video: UdpSocket,
    audio: std::sync::Arc<UdpSocket>,
}

struct Feedback {
    sender: SrtcpSender,
    ssrc: u32,
}

impl Feedback {
    fn new(leg: &MediaLeg) -> Self {
        Self {
            sender: SrtcpSender::new(leg.send_master(), leg.local_ssrc),
            ssrc: leg.local_ssrc,
        }
    }

    async fn report(&mut self, socket: &UdpSocket, lost: Option<u32>) -> Result<()> {
        let mut bytes = Vec::with_capacity(12);
        if let Some(remote) = lost {
            // The Mac accepts a standalone PSFB PLI on the picture leg.
            bytes.extend([0x81, 206, 0, 2]);
            bytes.extend(self.ssrc.to_be_bytes());
            bytes.extend(remote.to_be_bytes());
        } else {
            bytes.extend([0x80, 201, 0, 1]);
            bytes.extend(self.ssrc.to_be_bytes());
        }
        self.send(socket, &bytes).await
    }

    async fn send(&mut self, socket: &UdpSocket, bytes: &[u8]) -> Result<()> {
        let protected = self
            .sender
            .seal(bytes)
            .map_err(|error| VncError::Protocol(error.to_string()))?;
        socket.send(&protected).await.map_err(udp_unavailable)?;
        Ok(())
    }
}

struct Pictures {
    epoch: Instant,
    health: AppleVideoLiveness,
    height: u16,
    batch: Option<StripBatch>,
    last_presented: Option<u32>,
    rate: AppleRateFeedback,
    reports_sent: u32,
    liveness_requests: u32,
    stream: AppleH264Stream,
    hevc: Option<super::hevc_live::HevcVideo>,
    receiver: SrtpReceiver,
    audio_feedback: Feedback,
    video_feedback: Feedback,
}

impl Pictures {
    fn new(answer: &MediaAgreement) -> Self {
        Self {
            epoch: Instant::now(),
            health: AppleVideoLiveness::new(answer.video.receive_master()),
            height: answer.backing_size.1,
            batch: None,
            last_presented: None,
            rate: AppleRateFeedback::default(),
            reports_sent: 0,
            liveness_requests: 0,
            stream: AppleH264Stream::new(answer.backing_size),
            hevc: answer
                .hevc
                .then(|| super::hevc_live::HevcVideo::new(answer)),
            receiver: SrtpReceiver::discover(answer.video.receive_master()),
            audio_feedback: Feedback::new(&answer.audio),
            video_feedback: Feedback::new(&answer.video),
        }
    }
}

struct StripBatch {
    timestamp: u32,
    due: Instant,
    rects: Vec<DecodedRect>,
}

pub(crate) struct MediaUpdate {
    pub rects: Vec<DecodedRect>,
    pub new_picture: bool,
}

impl Pictures {
    fn flush_batch(&mut self) -> Option<MediaUpdate> {
        let batch = self.batch.take()?;
        Some(MediaUpdate {
            new_picture: self.last_presented.replace(batch.timestamp) != Some(batch.timestamp),
            rects: batch.rects,
        })
    }

    fn queue_strip(&mut self, timestamp: u32, update: DecodedRect) -> Option<MediaUpdate> {
        let previous = if self
            .batch
            .as_ref()
            .is_some_and(|b| b.timestamp != timestamp)
        {
            self.flush_batch()
        } else {
            None
        };
        let batch = self.batch.get_or_insert_with(|| StripBatch {
            timestamp,
            // Sparse pictures often contain only the top strip. Bound the
            // wait even if the screen becomes completely idle.
            due: Instant::now() + Duration::from_millis(8),
            rects: Vec::with_capacity(4),
        });
        if update.rect.y + update.rect.height == self.height || batch.rects.len() >= 3 {
            batch.due = Instant::now();
        }
        batch.rects.push(update);
        previous
    }
}

pub(crate) struct LiveMedia {
    route: MediaRoute,
    setup: MediaSetup,
    sockets: Option<Sockets>,
    pictures: Option<Pictures>,
    #[cfg(target_os = "macos")]
    sound: Option<super::audio::Sound>,
    #[cfg(target_os = "macos")]
    audio_output: Option<std::sync::Arc<dyn remote_core::AudioOutput>>,
    first_frame_due: Option<Instant>,
    buffer: Vec<u8>,
    pub bytes_received: u64,
}

impl LiveMedia {
    pub fn new(
        route: MediaRoute,
        setup: MediaSetup,
        _audio_output: Option<&std::sync::Arc<dyn remote_core::AudioOutput>>,
    ) -> Self {
        Self {
            route,
            setup,
            sockets: None,
            pictures: None,
            #[cfg(target_os = "macos")]
            sound: None,
            #[cfg(target_os = "macos")]
            audio_output: _audio_output.cloned(),
            first_frame_due: Some(Instant::now() + Duration::from_secs(15)),
            buffer: vec![0; 65536],
            bytes_received: 0,
        }
    }

    pub async fn control(
        &mut self,
        rect: &PseudoRect,
        writer: &mut (impl AsyncWrite + Unpin),
        events: &tokio::sync::mpsc::Sender<remote_core::SessionEvent>,
    ) -> Result<()> {
        self.setup.observe(rect)?;
        if self.pictures.is_some() && self.setup.waiting() {
            // The Mac has retired the old sources. Release their fixed ports
            // and keys before binding the replacement and reset decoder state
            // with the new stream's first IDR.
            self.pictures = None;
            #[cfg(target_os = "macos")]
            if let Some(sound) = self.sound.take() {
                sound.stop().await;
            }
            self.sockets = None;
            self.first_frame_due = Some(Instant::now() + Duration::from_secs(15));
            if self.setup.needs_layout() {
                writer.write_all(&MediaSetup::encodings()).await?;
                writer.flush().await?;
            }
        }
        if let Some(ports) = self.setup.ports_to_bind() {
            self.sockets = Some(Sockets {
                audio: self
                    .route
                    .bind(ports.audio.get())
                    .map_err(udp_unavailable)?
                    .into(),
                video: self
                    .route
                    .bind(ports.video.get())
                    .map_err(udp_unavailable)?,
            });
            self.setup.send_encrypted_offer(writer).await?;
            tracing::info!("Apple media offer sent");
        }
        if let Some(answer) = self.setup.take_agreement() {
            #[cfg(target_os = "macos")]
            if let Some(sockets) = &self.sockets {
                self.sound = Some(super::audio::Sound::start(
                    sockets.audio.clone(),
                    answer.audio.receive_master(),
                    events.clone(),
                    self.audio_output.clone(),
                ));
            }
            events
                .send(remote_core::SessionEvent::Protocol(
                    remote_core::ProtocolEvent::VncScreenMode(
                        remote_core::VncScreenMode::HighPerformance,
                    ),
                ))
                .await
                .map_err(|_| VncError::Cancelled)?;
            self.pictures = Some(Pictures::new(&answer));
            tracing::info!(size = ?answer.backing_size, "Apple media offer accepted");
            self.tick().await?;
        }
        Ok(())
    }

    pub async fn tick(&mut self) -> Result<()> {
        if self
            .first_frame_due
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            if self.setup.offered_hevc()
                || (self.bytes_received > 0
                    && self.pictures.as_ref().is_some_and(|p| p.hevc.is_some()))
            {
                return Err(VncError::AppleHevc(
                    "timed out waiting for the negotiated four-strip picture".into(),
                ));
            }
            let stage = if self.pictures.is_some() {
                "first complete video picture"
            } else if self.sockets.is_some() {
                "media answer"
            } else {
                "virtual display and media ports"
            };
            return Err(VncError::AppleMediaUnavailable(format!(
                "timed out waiting for Apple High Performance {stage}"
            )));
        }
        let health = self
            .pictures
            .as_mut()
            .filter(|_| self.first_frame_due.is_none())
            .map(|p| p.health.check(p.epoch.elapsed()));
        match health {
            Some(VideoHealth::Unavailable) => {
                return Err(VncError::AppleMediaUnavailable(
                    "Apple video UDP stopped responding after the first picture".into(),
                ))
            }
            Some(VideoHealth::RefreshPicture) => self.refresh().await?,
            _ => {}
        }
        if let (Some(sockets), Some(pictures)) = (&self.sockets, &mut self.pictures) {
            if health == Some(VideoHealth::RequestPicture) {
                let source = pictures
                    .hevc
                    .as_ref()
                    .and_then(|v| v.first_source())
                    .or_else(|| pictures.receiver.source());
                if let Some(ssrc) = source {
                    pictures
                        .video_feedback
                        .report(&sockets.video, Some(ssrc))
                        .await?;
                    pictures.liveness_requests += 1;
                }
            }
            pictures.video_feedback.report(&sockets.video, None).await?;
            pictures.audio_feedback.report(&sockets.audio, None).await?;
        }
        self.request_keyframe_if_due(true).await
    }

    pub async fn refresh(&mut self) -> Result<()> {
        if let Some(pictures) = &mut self.pictures {
            self.first_frame_due = Some(Instant::now() + Duration::from_secs(15));
            pictures.batch = None;
            if let Some(hevc) = &mut pictures.hevc {
                hevc.refresh();
            } else {
                pictures.stream.discard_picture();
            }
        }
        self.request_keyframe_if_due(false).await
    }

    pub async fn request_keyframe_if_due(&mut self, periodic: bool) -> Result<()> {
        let (Some(sockets), Some(pictures)) = (&self.sockets, &mut self.pictures) else {
            return Ok(());
        };
        let request = if let Some(hevc) = &mut pictures.hevc {
            hevc.request(periodic)
        } else {
            pictures
                .receiver
                .source()
                .filter(|_| pictures.stream.take_keyframe_request(periodic))
        };
        if let Some(ssrc) = request {
            pictures
                .video_feedback
                .report(&sockets.video, Some(ssrc))
                .await?;
        }
        Ok(())
    }

    pub async fn acknowledge(&mut self) -> Result<()> {
        if let (Some(sockets), Some(pictures)) = (&self.sockets, &mut self.pictures) {
            if let Some(ack) = pictures
                .hevc
                .as_mut()
                .and_then(|v| v.take_ack(pictures.video_feedback.ssrc))
            {
                pictures.video_feedback.send(&sockets.video, &ack).await?;
            }
        }
        Ok(())
    }

    pub async fn rate_report(&mut self) -> Result<()> {
        if let (Some(sockets), Some(pictures)) = (&self.sockets, &mut self.pictures) {
            let feedback = &mut pictures.video_feedback;
            if let Some(report) = pictures
                .rate
                .report(feedback.ssrc, pictures.epoch.elapsed())
            {
                feedback.send(&sockets.video, &report).await?;
                pictures.reports_sent += 1;
            }
        }
        Ok(())
    }

    pub fn sample(&mut self) -> Option<remote_core::AppleMediaTiming> {
        let pictures = self.pictures.as_mut()?;
        let mut sample = match &mut pictures.hevc {
            Some(hevc) => hevc.sample(),
            None => pictures.stream.sample_timing(),
        };
        sample.keyframe_requests += std::mem::take(&mut pictures.liveness_requests);
        sample.rate_reports = std::mem::take(&mut pictures.reports_sent);
        #[cfg(target_os = "macos")]
        if let Some(sound) = &self.sound {
            sound.sample(&mut sample);
        }
        Some(sample)
    }

    pub async fn receive(media: &mut Option<Self>) -> Result<Option<MediaUpdate>> {
        let Some(media) = media else {
            return pending().await;
        };
        let (Some(sockets), Some(pictures)) = (&media.sockets, &mut media.pictures) else {
            return pending().await;
        };
        let buffer = &mut media.buffer;
        let first_frame_due = &mut media.first_frame_due;
        let bytes_received = &mut media.bytes_received;
        if let Some(hevc) = &mut pictures.hevc {
            let had_pending = hevc.reorder_deadline().is_some();
            let advanced = had_pending && hevc.drain()?;
            let update = if advanced || (had_pending && hevc.reorder_deadline().is_none()) {
                // Yield an assembled strip or a newly expired gap to the outer
                // loop before waiting for another socket read or decoder result.
                None
            } else {
                let batch_due = pictures.batch.as_ref().map(|b| b.due);
                let reorder_due = hevc.reorder_deadline().map(Instant::from_std);
                let due = batch_due.into_iter().chain(reorder_due).min();
                let read_video = !hevc.backpressured();
                tokio::select! {
                    biased;
                    _ = wait_until(due) => {
                        return Ok(if batch_due == due { pictures.flush_batch() } else { None });
                    }
                    completed = hevc.decoded() => completed?,
                    len = sockets.video.recv(buffer), if read_video => {
                        let len = len.map_err(udp_unavailable)?;
                        *bytes_received += len as u64;
                        let data = &mut buffer[..len];
                        if data.get(1).map(|pt| pt & 127) == Some(100) {
                            let now = pictures.epoch.elapsed();
                            if hevc.receive(data, &mut pictures.rate, now)? {
                                pictures.health.received_picture_packet(now);
                            }
                        } else {
                            pictures.health.receive_report(data, pictures.epoch.elapsed());
                        }
                        None
                    }
                }
            };
            if hevc.complete_display() {
                *first_frame_due = None;
            } else {
                first_frame_due.get_or_insert_with(|| Instant::now() + Duration::from_secs(15));
            }
            return Ok(update.and_then(|(ts, rect)| pictures.queue_strip(ts, rect)));
        }
        let len = sockets.video.recv(buffer).await.map_err(udp_unavailable)?;
        *bytes_received += len as u64;
        let data = &mut buffer[..len];
        if data.get(1).map(|pt| pt & 0x7f) != Some(123) {
            pictures
                .health
                .receive_report(data, pictures.epoch.elapsed());
            return Ok(None);
        }
        let Ok(packet) = pictures.receiver.open(data) else {
            return Ok(None);
        };
        let now = pictures.epoch.elapsed();
        pictures.health.received_picture_packet(now);
        pictures.rate.received(packet.timestamp, now);
        let frame = pictures
            .stream
            .push(packet)
            .map_err(|e| VncError::Protocol(format!("Apple H.264: {e}")))?;
        if frame.is_some() {
            *first_frame_due = None;
        }
        Ok(frame.map(|f| MediaUpdate {
            rects: vec![f.into_update()],
            new_picture: true,
        }))
    }
}

pub(super) async fn wait_until(due: Option<Instant>) {
    match due {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => pending().await,
    }
}
