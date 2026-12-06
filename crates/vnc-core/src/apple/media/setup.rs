use std::num::NonZeroU16;

use tokio::io::AsyncWriteExt;

use super::{offer::MediaOffer, MediaLeg, MediaReply};
use crate::apple::{session_encodings, wire, RecordStream};
use crate::error::{Result, VncError};
use crate::proto::{messages, pseudo::PseudoRect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaPorts {
    pub audio: NonZeroU16,
    pub video: NonZeroU16,
}

/// A confirmed single-display media format. UDP liveness and the first
/// decoded picture are established separately.
pub struct MediaAgreement {
    pub hevc: bool,
    pub ports: MediaPorts,
    pub display_id: u32,
    pub backing_size: (u16, u16),
    pub audio: MediaLeg,
    pub video: MediaLeg,
    pub audio_answer: Vec<u8>,
    pub video_answer: Vec<u8>,
}

/// First High Performance negotiation, after Apple authentication and rekey.
/// The session owns socket binding and deadlines. A fresh setup is required
/// after a failed write or a rejected offer.
pub struct MediaSetup {
    prefer_hevc: bool,
    state: State,
}

enum State {
    Waiting {
        display: Option<Display>,
        ports: Option<MediaPorts>,
    },
    Offered {
        display: Display,
        ports: MediaPorts,
        offer: Box<MediaOffer>,
    },
    Answered(Box<MediaAgreement>),
    Streaming(Display),
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Display {
    id: u32,
    backing: (u16, u16),
}

impl MediaSetup {
    /// Send the canonical SDR display and advertise media control, in that
    /// order, using the encrypted record stream. Both client commands are
    /// required in the Apple ServerInit bitmap before altering the display.
    pub async fn start(stream: &mut RecordStream, commands: &[u8; 16]) -> Result<Self> {
        Self::start_encrypted(stream, commands, true).await
    }

    pub(crate) async fn start_encrypted(
        stream: &mut (impl tokio::io::AsyncWrite + Unpin),
        commands: &[u8; 16],
        prefer_hevc: bool,
    ) -> Result<Self> {
        if !Self::supported(commands) {
            return Err(VncError::AppleMediaUnavailable(
                "The Mac did not advertise High Performance screen sharing.".into(),
            ));
        }

        stream.write_all(&wire::high_performance_display()).await?;
        stream.write_all(&Self::encodings()).await?;
        stream.flush().await?;
        Ok(Self {
            prefer_hevc,
            state: State::Waiting {
                display: None,
                ports: None,
            },
        })
    }

    pub(crate) fn supported(commands: &[u8; 16]) -> bool {
        [
            wire::client_msg::SET_DISPLAY_CONFIGURATION,
            wire::client_msg::MEDIA_CONFIGURATION,
        ]
        .into_iter()
        .all(|command| commands[usize::from(command / 8)] & (0x80 >> (command % 8)) != 0)
    }

    pub(crate) fn encodings() -> Vec<u8> {
        let mut encodings = session_encodings();
        encodings.splice(
            0..0,
            [
                wire::encoding::MEDIA_ANNOUNCE,
                // The Mac requires both display encodings to publish its layout.
                wire::encoding::DISPLAY_INFO,
                wire::encoding::CURSOR_POSITION,
            ],
        );
        messages::set_encodings(&encodings)
    }

    pub(crate) fn waiting(&self) -> bool {
        matches!(self.state, State::Waiting { .. })
    }

    pub(crate) fn needs_layout(&self) -> bool {
        matches!(
            self.state,
            State::Waiting {
                ports: Some(_),
                display: None
            }
        )
    }

    /// Feed the pseudo-rectangles from the encrypted RFB reader. The Mac can
    /// announce the layout and ports in either order. An answer before the
    /// offer is ignored, as in the native client.
    pub fn observe(&mut self, rectangle: &PseudoRect) -> Result<()> {
        let result = match rectangle {
            PseudoRect::AppleLayout(layout) => self.observe_layout(layout),
            PseudoRect::AppleMedia(body) => {
                MediaReply::parse(body).and_then(|reply| self.observe_reply(reply))
            }
            _ => Ok(()),
        };
        if result.is_err() {
            self.state = State::Failed;
        }
        result
    }

    fn observe_layout(&mut self, layout: &wire::DisplayLayout) -> Result<()> {
        let current = confirmed_display(layout)?;
        match &mut self.state {
            State::Waiting { display, .. } => *display = current,
            State::Streaming(display) if current != Some(*display) => {
                self.state = State::Waiting {
                    display: current,
                    ports: None,
                };
            }
            State::Offered { display, .. } if current != Some(*display) => {
                return Err(VncError::Protocol(
                    "the Apple virtual display changed during the media offer".into(),
                ));
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn offered_hevc(&self) -> bool {
        matches!(&self.state, State::Offered {offer,..} if offer.hevc)
    }

    fn observe_reply(&mut self, reply: MediaReply<'_>) -> Result<()> {
        match reply {
            MediaReply::Rejected { kind, subcode } => {
                if kind == 2 && self.offered_hevc() {
                    return Err(VncError::AppleHevc(format!(
                        "Mac rejected media configuration ({kind}/{subcode})"
                    )));
                }
                return Err(VncError::AppleMediaUnavailable(format!(
                    "the Mac rejected the Apple High Performance stream ({kind}/{subcode})"
                )));
            }
            MediaReply::Ports {
                audio,
                video,
                second_video,
            } => {
                if second_video.is_some() {
                    return Err(unexpected_second_video());
                }
                let announced = MediaPorts { audio, video };
                match &mut self.state {
                    State::Waiting { ports, .. } => *ports = Some(announced),
                    State::Streaming(_) => {
                        self.state = State::Waiting {
                            display: None,
                            ports: Some(announced),
                        };
                    }
                    State::Offered { ports, .. } if *ports != announced => {
                        return Err(VncError::Protocol(
                            "the Mac changed its media ports during the offer".into(),
                        ));
                    }
                    _ => {}
                }
            }
            MediaReply::Answer {
                audio,
                video,
                second_video,
            } => {
                if matches!(self.state, State::Offered { .. }) {
                    if second_video.is_some() {
                        return Err(unexpected_second_video());
                    }
                    let State::Offered {
                        display,
                        ports,
                        offer,
                    } = std::mem::replace(&mut self.state, State::Failed)
                    else {
                        unreachable!("offer was matched above");
                    };
                    let MediaOffer {
                        audio: audio_leg,
                        video: video_leg,
                        hevc,
                        ..
                    } = *offer;
                    let profile = if hevc {
                        super::VideoProfile::HevcStrips
                    } else {
                        super::VideoProfile::AvcPicture
                    };
                    profile
                        .confirm_answer(audio, video, display.backing)
                        .map_err(|error| match error {
                            VncError::Protocol(reason) if hevc => VncError::AppleHevc(reason),
                            VncError::Protocol(reason) => VncError::AppleMediaUnavailable(reason),
                            error => error,
                        })?;
                    self.state = State::Answered(Box::new(MediaAgreement {
                        hevc,
                        ports,
                        display_id: display.id,
                        backing_size: display.backing,
                        audio: audio_leg,
                        video: video_leg,
                        audio_answer: audio.to_vec(),
                        video_answer: video.to_vec(),
                    }));
                }
            }
            MediaReply::Unknown(_) => {}
        }
        Ok(())
    }

    /// The caller can bind the two UDP legs once both the display and ports
    /// are confirmed. The port numbers are from the authenticated Mac.
    pub fn ports_to_bind(&self) -> Option<MediaPorts> {
        match self.state {
            State::Waiting {
                display: Some(_),
                ports,
            } => ports,
            _ => None,
        }
    }

    /// Send one offer once the caller has bound the announced UDP ports.
    /// Returns false when no offer is due. An interrupted write fails the
    /// setup so a retry cannot send a second offer on the same connection.
    pub async fn send_offer(&mut self, stream: &mut RecordStream) -> Result<bool> {
        self.send_encrypted_offer(stream).await
    }

    pub(crate) async fn send_encrypted_offer(
        &mut self,
        stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    ) -> Result<bool> {
        let State::Waiting {
            display: Some(display),
            ports: Some(ports),
        } = self.state
        else {
            return Ok(false);
        };
        self.state = State::Failed;
        let (w, h) = display.backing;
        let strip = (h / 4).next_multiple_of(16);
        let hevc = self.prefer_hevc
            && w <= 4096
            && h <= 2160
            && strip >= 64
            && 3 * strip < h
            && 4 * strip >= h
            && remote_video_hevc::available();
        let offer = Box::new(MediaOffer::new(hevc));
        let message = offer.encode(display.backing)?;
        stream.write_all(&message).await?;
        stream.flush().await?;
        self.state = State::Offered {
            display,
            ports,
            offer,
        };
        Ok(true)
    }

    /// Transfer the fresh keys to the receiver. Further port announcements
    /// start a new negotiation and require a fresh display confirmation.
    pub fn take_agreement(&mut self) -> Option<Box<MediaAgreement>> {
        let agreement = self.agreement()?;
        let display = Display {
            id: agreement.display_id,
            backing: agreement.backing_size,
        };
        match std::mem::replace(&mut self.state, State::Streaming(display)) {
            State::Answered(agreement) => Some(agreement),
            _ => unreachable!(),
        }
    }

    pub fn agreement(&self) -> Option<&MediaAgreement> {
        match &self.state {
            State::Answered(agreement) => Some(agreement),
            _ => None,
        }
    }
}

fn confirmed_display(layout: &wire::DisplayLayout) -> Result<Option<Display>> {
    if !layout.is_virtual_session() {
        return Ok(None);
    }
    let [display] = layout.displays.as_slice() else {
        return Err(VncError::Protocol(
            "expected one Apple High Performance virtual display".into(),
        ));
    };
    let (width, height) = (display.global.width, display.global.height);
    if width == 0
        || height == 0
        || width > 3840
        || height > 2160
        || width % 2 != 0
        || height % 2 != 0
    {
        return Err(VncError::Protocol(
            "invalid Apple High Performance display geometry".into(),
        ));
    }
    Ok(Some(Display {
        id: display.id,
        backing: (width, height),
    }))
}

fn unexpected_second_video() -> VncError {
    VncError::Protocol(
        "the Mac replied with two High Performance displays to a single-display session".into(),
    )
}
