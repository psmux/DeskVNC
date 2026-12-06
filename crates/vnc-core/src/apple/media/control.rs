use std::num::NonZeroU16;

use crate::error::{Result, VncError};

/// A control message carried in an Apple media rectangle (RFB encoding 1010).
/// The answer contains bounded AVConference blobs, one per announced leg.
#[derive(Debug, PartialEq, Eq)]
pub enum MediaReply<'a> {
    Ports {
        audio: NonZeroU16,
        video: NonZeroU16,
        second_video: Option<NonZeroU16>,
    },
    Answer {
        audio: &'a [u8],
        video: &'a [u8],
        second_video: Option<&'a [u8]>,
    },
    Rejected {
        kind: u32,
        subcode: u32,
    },
    Unknown(u16),
}

impl<'a> MediaReply<'a> {
    /// Interpret the rectangle body after the `u16` length. The media state
    /// machine is responsible for matching the reply to its current offer.
    pub fn parse(body: &'a [u8]) -> Result<Self> {
        if !(8..=usize::from(u16::MAX)).contains(&body.len()) {
            return Err(invalid_reply());
        }
        match word(&body[..2]) {
            1 if body.len() >= 36 => {
                let audio = enabled_port(&body[8..14])?.ok_or_else(invalid_reply)?;
                let video = enabled_port(&body[14..20])?.ok_or_else(invalid_reply)?;
                let second_video = enabled_port(&body[20..26])?;
                if audio == video || second_video == Some(audio) || second_video == Some(video) {
                    return Err(invalid_reply());
                }
                Ok(Self::Ports {
                    audio,
                    video,
                    second_video,
                })
            }
            2 if body.len() >= 18 => {
                let audio_len = usize::from(word(&body[8..10]));
                let video_len = usize::from(word(&body[10..12]));
                let second_len = usize::from(word(&body[12..14]));
                if audio_len == 0
                    || video_len == 0
                    || body.len() != 18 + audio_len + video_len + second_len
                {
                    return Err(invalid_reply());
                }
                let (audio, remaining) = body[18..].split_at(audio_len);
                let (video, second) = remaining.split_at(video_len);
                Ok(Self::Answer {
                    audio,
                    video,
                    second_video: (!second.is_empty()).then_some(second),
                })
            }
            3 if body.len() == 16 => Ok(Self::Rejected {
                kind: long(&body[8..12]),
                subcode: long(&body[12..16]),
            }),
            1..=3 => Err(invalid_reply()),
            other => Ok(Self::Unknown(other)),
        }
    }
}

fn enabled_port(bytes: &[u8]) -> Result<Option<NonZeroU16>> {
    if long(&bytes[2..6]) & 1 == 0 {
        return Ok(None);
    }
    Ok(Some(
        NonZeroU16::new(word(&bytes[..2])).ok_or_else(invalid_reply)?,
    ))
}

fn word(bytes: &[u8]) -> u16 {
    u16::from_be_bytes(bytes.try_into().expect("two header bytes"))
}

fn long(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes.try_into().expect("four header bytes"))
}

fn invalid_reply() -> VncError {
    VncError::Protocol("invalid Apple media-stream reply".into())
}
