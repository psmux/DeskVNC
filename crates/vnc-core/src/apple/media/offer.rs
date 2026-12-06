//! AVConference offer format from the public interoperability measurements in
//! zDesk, commit 1bfdb3ea6b82ef3fbd45ba90580962fd57f10ddb (docs/apple-vnc-889.md).
//! One display with four HEVC strips or one full-picture AVC stream.

use std::io::Write;

use flate2::{write::ZlibEncoder, Compression};
use plist::{Dictionary, Value};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::apple::wire;
use crate::error::{Result, VncError};

pub(super) struct MediaOffer {
    id: Uuid,
    pub(super) hevc: bool,
    pub(super) audio: MediaLeg,
    pub(super) video: MediaLeg,
}

pub struct MediaLeg {
    pub local_ssrc: u32,
    send: Zeroizing<[u8; 46]>,
    receive: Zeroizing<[u8; 46]>,
}

impl MediaLeg {
    fn new(local_ssrc: u32) -> Self {
        let mut send = Zeroizing::new([0; 46]);
        let mut receive = Zeroizing::new([0; 46]);
        rand::fill(&mut send[..]);
        rand::fill(&mut receive[..]);
        Self {
            local_ssrc,
            send,
            receive,
        }
    }

    pub fn send_master(&self) -> &[u8; 46] {
        &self.send
    }

    pub fn receive_master(&self) -> &[u8; 46] {
        &self.receive
    }
}

impl MediaOffer {
    pub(super) fn new(hevc: bool) -> Self {
        let audio_ssrc = rand::random();
        let video_ssrc = rand::random::<u32>();
        Self {
            id: Uuid::new_v4(),
            hevc,
            audio: MediaLeg::new(audio_ssrc),
            video: MediaLeg::new(if video_ssrc == audio_ssrc {
                video_ssrc.wrapping_add(1)
            } else {
                video_ssrc
            }),
        }
    }

    pub(super) fn encode(&self, size: (u16, u16)) -> Result<Zeroizing<Vec<u8>>> {
        let call_id = self.id.hyphenated().to_string().to_ascii_uppercase();
        let audio = property_list(8, &call_id, audio_description(self.audio.local_ssrc))?;
        let video = property_list(
            7,
            &call_id,
            video_description(self.video.local_ssrc, size, self.hevc),
        )?;

        const PREFIX: usize = 0x80;
        let length = PREFIX + audio.len() + 92 + video.len();
        let body_len = u16::try_from(length - 4).map_err(|_| {
            VncError::Protocol("Apple media offer exceeds the RFB message limit".into())
        })?;
        let mut out = Zeroizing::new(Vec::with_capacity(length));
        out.extend_from_slice(&[wire::client_msg::MEDIA_CONFIGURATION, 0]);
        out.extend_from_slice(&body_len.to_be_bytes());
        out.extend_from_slice(&3u16.to_be_bytes()); // message version
        out.extend_from_slice(&0u32.to_be_bytes()); // native Screen Sharing flags
        out.extend_from_slice(&(audio.len() as u16).to_be_bytes());
        out.extend_from_slice(&(video.len() as u16).to_be_bytes());
        out.extend_from_slice(&[0; 6]); // second video length, reserved word
        out.extend_from_slice(self.id.as_bytes());
        out.extend_from_slice(self.audio.send_master());
        out.extend_from_slice(self.audio.receive_master());
        debug_assert_eq!(out.len(), PREFIX);
        out.extend_from_slice(&audio);
        out.extend_from_slice(self.video.send_master());
        out.extend_from_slice(self.video.receive_master());
        out.extend_from_slice(&video);
        Ok(out)
    }
}

fn property_list(mode: u64, call_id: &str, description: Fields) -> Result<Vec<u8>> {
    let mut deflate = ZlibEncoder::new(Vec::new(), Compression::default());
    deflate.write_all(&description.0)?;
    let mut dict = Dictionary::new();
    dict.insert(
        "avcMediaStreamNegotiatorMode".into(),
        Value::Integer(mode.into()),
    );
    dict.insert(
        "avcMediaStreamNegotiatorMediaBlob".into(),
        Value::Data(deflate.finish()?),
    );
    dict.insert(
        "avcMediaStreamOptionCallID".into(),
        Value::String(call_id.into()),
    );
    // macOS 26.6 compatibility values from the captured viewer offer.
    let mut endpoint = Fields::default();
    endpoint.numbers(&[(1, 0), (2, 1)]);
    endpoint.blob(3, b"VirtualMac2,1");
    endpoint.blob(4, b"2215.5.1");
    endpoint.blob(5, b"25G83");
    dict.insert(
        "avcMediaStreamOptionRemoteEndpointInfo".into(),
        Value::Data(endpoint.0),
    );
    let mut bytes = Vec::new();
    Value::Dictionary(dict)
        .to_writer_binary(&mut bytes)
        .map_err(|_| VncError::Protocol("could not encode AVConference offer".into()))?;
    Ok(bytes)
}

fn audio_description(ssrc: u32) -> Fields {
    let mut stream = Fields::default();
    // Offer only the audio codec the receiver implements: AAC-ELD (PT 101).
    stream.numbers(&[
        (1, u64::from(ssrc)),
        (2, 0),
        (3, 0),
        (4, 0x1000),
        (5, 0),
        (6, 0),
    ]);
    description(3, stream, false)
}

fn video_description(ssrc: u32, (width, height): (u16, u16), hevc: bool) -> Fields {
    // The tile count applies to every codec in this offer. Advertise the
    // matching codec only: tiled AVC cannot be consumed by the AVC receiver.
    let (pt, levels, features, profile): (u64, &[u64], &[u8], u64) = if hevc {
        (
            100,
            &[1, 2],
            b"FLS;LF:-1;POS:5;EOD:1;HTS:2;RR:3;POSE:4;AR:4/3,5/8;XR:4/3,5/8;",
            14,
        )
    } else {
        (
            123,
            &[1, 2, 1, 2],
            b"FLS;MS:-1;LF:-1;LTR;CABAC;POS:0;EOD:1;HTS:2;RR:3;AR:4/3,5/8;XR:4/3,5/8;",
            1,
        )
    };
    let mut codec = Fields::default();
    codec.numbers(&[(1, pt)]);
    for &level in levels {
        let mut capability = Fields::default();
        capability.numbers(&[(1, 1), (2, level), (3, 50_115), (4, 0)]);
        codec.blob(2, &capability.0);
    }
    codec.blob(3, features);
    codec.numbers(&[(4, profile)]);
    let mut stream = Fields::default();
    stream.numbers(&[(1, u64::from(ssrc)), (2, 0)]);
    stream.blob(3, &codec.0);
    stream.numbers(&[
        (4, u64::from(width)),
        (5, u64::from(height)),
        (6, if hevc { 4 } else { 1 }),
        (7, 1),
        (8, 63),
        (9, 1),
        (12, 1),
    ]);
    description(5, stream, true)
}

const CODEC_ENTRIES: [(u64, u64, Option<u64>); 10] = [
    (1, 299, None),
    (4074, 0, Some(16_384)),
    (0, 75_000_000, Some(524_288)),
    (0, 20_000_000, Some(98_304)),
    (0, 40_000_000, Some(12_288)),
    (0, 60_000_000, Some(262_144)),
    (16, 4100, None),
    (0, 100_000_000, Some(1_048_576)),
    (4, 6500, None),
    (0, 6_000_000, Some(131_072)),
];

fn description(field: u8, stream: Fields, video: bool) -> Fields {
    let mut message = Fields::default();
    message.numbers(&[(1, 1), (2, 1)]);
    message.blob(field, &stream.0);
    message.blob(6, b"Viceroy 1.7.0");
    message.numbers(&[(8, 0)]);
    let mut entries = CODEC_ENTRIES;
    if video {
        entries[..=4].rotate_right(1); // video lists the 40 Mb/s entry first
    }
    for (codec, rate, extra) in entries {
        let mut entry = Fields::default();
        entry.numbers(&[(1, codec), (2, rate)]);
        if let Some(extra) = extra {
            entry.numbers(&[(3, extra)]);
        }
        message.blob(9, &entry.0);
    }
    // Field 13 differs between the captured audio and video profiles.
    let profile = if video {
        17_169_649_764_516_085_760
    } else {
        17_169_649_764_059_066_368
    };
    message.numbers(&[(13, profile), (14, 2), (16, 0)]);
    message
}

#[derive(Default)]
struct Fields(Vec<u8>);

impl Fields {
    fn numbers(&mut self, values: &[(u8, u64)]) {
        for &(field, value) in values {
            self.varint(u64::from(field) << 3);
            self.varint(value);
        }
    }

    fn blob(&mut self, field: u8, bytes: &[u8]) {
        self.varint((u64::from(field) << 3) | 2);
        self.varint(bytes.len() as u64);
        self.0.extend_from_slice(bytes);
    }

    fn varint(&mut self, mut value: u64) {
        while value >= 128 {
            self.0.push((value as u8) | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }
}
