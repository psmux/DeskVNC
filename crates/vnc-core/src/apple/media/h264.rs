use std::time::{Duration, Instant};

use remote_core::{DecodedRect, Rect, RectPayload};
use remote_media_transport::RtpPacket;
use remote_video_decode::{H264AccessUnit, H264Error};

const H264_PAYLOAD_TYPE: u8 = 123;
const MAX_PICTURE_BYTES: usize = 8 * 1024 * 1024;
const START_CODE: [u8; 4] = [0, 0, 0, 1];

#[derive(Debug, thiserror::Error)]
pub enum AppleH264StreamError {
    #[error("invalid or unsupported Apple H.264 media payload")]
    Payload,
    #[error("Apple H.264 picture exceeds the assembly limit")]
    PictureTooLarge,
    #[error(transparent)]
    AccessUnit(#[from] H264Error),
}

/// A complete picture in decode order. Its size and Annex B structure have
/// passed the shared H.264 access-unit checks.
#[derive(Debug)]
pub struct AppleH264Frame {
    pub timestamp: u32,
    update: DecodedRect,
}

impl AppleH264Frame {
    /// Send this whole-display update through the existing video pipeline.
    pub fn into_update(self) -> DecodedRect {
        self.update
    }
}

/// Reassemble a single-tile Apple H.264 stream as observed on payload type
/// 123. Input is one SSRC in RTP packet order. After a gap or an invalid
/// picture, dependent pictures are withheld until a new IDR with parameters.
pub struct AppleH264Stream {
    size: (u16, u16),
    next_index: Option<u64>,
    timestamp: Option<u32>,
    fragment: Option<u8>,
    bytes: Vec<u8>,
    needs_keyframe: bool,
    waiting_since: Option<Instant>,
    last_request: Option<Instant>,
    last_picture: Option<Instant>,
    timing: remote_core::AppleMediaTiming,
}

impl AppleH264Stream {
    pub fn new(size: (u16, u16)) -> Self {
        Self {
            size,
            next_index: None,
            timestamp: None,
            fragment: None,
            bytes: Vec::new(),
            needs_keyframe: true,
            waiting_since: None,
            last_request: None,
            last_picture: None,
            timing: Default::default(),
        }
    }

    /// The caller can request a new picture via RTCP PLI while this is true.
    pub fn needs_keyframe(&self) -> bool {
        self.needs_keyframe
    }

    /// Claim one PLI after loss, or on a periodic check before the first IDR.
    /// Calling this after each datagram also retries a lost request, at most
    /// four times per second while dependent pictures keep arriving.
    pub fn take_keyframe_request(&mut self, periodic: bool) -> bool {
        if !self.needs_keyframe || (self.waiting_since.is_none() && !periodic) {
            return false;
        }
        let now = Instant::now();
        if self
            .last_request
            .is_some_and(|last| now - last < Duration::from_millis(250))
        {
            return false;
        }
        self.waiting_since.get_or_insert(now);
        self.last_request = Some(now);
        self.timing.keyframe_requests += 1;
        true
    }

    /// Take per-interval picture timing, including recovery still in progress.
    pub fn sample_timing(&mut self) -> remote_core::AppleMediaTiming {
        let mut sample = std::mem::take(&mut self.timing);
        if let Some(start) = self.waiting_since {
            record_max_ms(&mut sample.max_keyframe_wait_ms, start.elapsed());
        }
        sample
    }

    /// `Ok(None)` means the picture is incomplete or cannot be decoded
    /// independently following loss. Late packets for an abandoned picture
    /// are discarded. Construct a new stream on a negotiated source change.
    pub fn push(
        &mut self,
        packet: RtpPacket<'_>,
    ) -> Result<Option<AppleH264Frame>, AppleH264StreamError> {
        if packet.payload_type != H264_PAYLOAD_TYPE {
            return Err(AppleH264StreamError::Payload);
        }
        if let Some(next) = self.next_index {
            if packet.index < next {
                return Ok(None);
            }
            if packet.index != next {
                self.discard_picture();
            }
        }
        self.next_index = packet.index.checked_add(1);
        if self
            .timestamp
            .is_some_and(|timestamp| timestamp != packet.timestamp)
        {
            self.discard_picture();
        }
        // A missing FU-A start or middle leaves tail fragments in flight.
        // Consume them without passing partial slices to the decoder.
        if self.needs_keyframe
            && self.bytes.is_empty()
            && self.fragment.is_none()
            && matches!(packet.payload, [indicator, flags, ..] if indicator & 31 == 28 && flags & 0x80 == 0)
        {
            return Ok(None);
        }
        self.timestamp = Some(packet.timestamp);
        let result = self.push_picture_packet(packet);
        if result.is_err() {
            self.discard_picture();
        }
        result
    }

    pub(super) fn discard_picture(&mut self) {
        self.timestamp = None;
        self.fragment = None;
        self.bytes.clear();
        self.needs_keyframe = true;
        self.waiting_since.get_or_insert_with(Instant::now);
    }

    fn push_picture_packet(
        &mut self,
        packet: RtpPacket<'_>,
    ) -> Result<Option<AppleH264Frame>, AppleH264StreamError> {
        let header = *packet
            .payload
            .first()
            .ok_or(AppleH264StreamError::Payload)?;
        match header & 31 {
            24 if self.fragment.is_none() && header & 0x80 == 0 => {
                let mut units = &packet.payload[1..];
                if units.is_empty() {
                    return Err(AppleH264StreamError::Payload);
                }
                while !units.is_empty() {
                    let [hi, lo, rest @ ..] = units else {
                        return Err(AppleH264StreamError::Payload);
                    };
                    let len = usize::from(u16::from_be_bytes([*hi, *lo]));
                    let (nal, tail) = rest
                        .split_at_checked(len)
                        .ok_or(AppleH264StreamError::Payload)?;
                    self.push_unit(nal)?;
                    units = tail;
                }
            }
            28 => self.push_fragment(packet.payload)?,
            _ if self.fragment.is_none() => self.push_unit(packet.payload)?,
            _ => return Err(AppleH264StreamError::Payload),
        }
        if !packet.marker {
            return Ok(None);
        }
        if self.fragment.is_some() {
            return Err(AppleH264StreamError::Payload);
        }
        self.timestamp = None;
        let access_unit = H264AccessUnit::parse(&self.bytes, self.size)?;
        let keyframe = access_unit.can_start_decoder();
        if !access_unit.has_picture() || (self.needs_keyframe && !keyframe) {
            self.bytes.clear();
            return Ok(None);
        }
        let reset = self.needs_keyframe;
        self.needs_keyframe = false;
        let now = Instant::now();
        if let Some(previous) = self.last_picture.replace(now) {
            record_max_ms(&mut self.timing.max_picture_gap_ms, now - previous);
        }
        if let Some(start) = self.waiting_since.take() {
            record_max_ms(&mut self.timing.max_keyframe_wait_ms, now - start);
        }
        Ok(Some(AppleH264Frame {
            timestamp: packet.timestamp,
            update: DecodedRect {
                rect: Rect::new(0, 0, self.size.0, self.size.1),
                payload: RectPayload::H264 {
                    data: std::mem::take(&mut self.bytes),
                    flags: 0,
                    context_id: 0,
                    reset,
                    keyframe,
                },
            },
        }))
    }

    fn push_unit(&mut self, nal: &[u8]) -> Result<(), AppleH264StreamError> {
        let header = *nal.first().ok_or(AppleH264StreamError::Payload)?;
        match header & 31 {
            // Apple embeds an avc1 sample entry before the IDR slices.
            18 if self.bytes.is_empty() => self.append_config(decoder_configuration(nal)?),
            1..=17 | 19..=23 => self.append_nal(nal),
            _ => Err(AppleH264StreamError::Payload),
        }
    }

    fn push_fragment(&mut self, payload: &[u8]) -> Result<(), AppleH264StreamError> {
        let [indicator, flags, body @ ..] = payload else {
            return Err(AppleH264StreamError::Payload);
        };
        let kind = flags & 31;
        let start = flags & 0x80 != 0;
        let end = flags & 0x40 != 0;
        let header = (indicator & 0xe0) | kind;
        if kind == 0
            || kind >= 24
            || kind == 18
            || header & 0x80 != 0
            || flags & 0x20 != 0
            || (start && end)
        {
            return Err(AppleH264StreamError::Payload);
        }
        if start && self.fragment.is_none() {
            self.append_nal(&[header])?;
            self.fragment = Some(header);
        } else if start || self.fragment != Some(header) {
            return Err(AppleH264StreamError::Payload);
        }
        self.append(body)?;
        if end {
            self.fragment = None;
        }
        Ok(())
    }

    fn append_nal(&mut self, nal: &[u8]) -> Result<(), AppleH264StreamError> {
        if nal.first().is_none_or(|header| header & 0x80 != 0) {
            return Err(AppleH264StreamError::Payload);
        }
        self.append(&START_CODE)?;
        self.append(nal)
    }

    fn append(&mut self, bytes: &[u8]) -> Result<(), AppleH264StreamError> {
        if bytes.len() > MAX_PICTURE_BYTES - self.bytes.len() {
            return Err(AppleH264StreamError::PictureTooLarge);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn append_config(&mut self, config: &[u8]) -> Result<(), AppleH264StreamError> {
        // AVCDecoderConfigurationRecord, ISO/IEC 14496-15. Extract only the
        // SPS/PPS records. Optional high-profile fields need no RTP conversion.
        let [1, _, _, _, _, sps_count, tail @ ..] = config else {
            return Err(AppleH264StreamError::Payload);
        };
        let mut tail = tail;
        self.append_parameters(&mut tail, sps_count & 31, 7)?;
        let (&pps_count, mut tail) = tail.split_first().ok_or(AppleH264StreamError::Payload)?;
        self.append_parameters(&mut tail, pps_count, 8)
    }

    fn append_parameters(
        &mut self,
        tail: &mut &[u8],
        count: u8,
        nal_type: u8,
    ) -> Result<(), AppleH264StreamError> {
        if count == 0 {
            return Err(AppleH264StreamError::Payload);
        }
        for _ in 0..count {
            let [hi, lo, rest @ ..] = *tail else {
                return Err(AppleH264StreamError::Payload);
            };
            let len = usize::from(u16::from_be_bytes([*hi, *lo]));
            let (nal, remaining) = rest
                .split_at_checked(len)
                .ok_or(AppleH264StreamError::Payload)?;
            if !matches!(nal.first(), Some(header) if header & 31 == nal_type) {
                return Err(AppleH264StreamError::Payload);
            }
            self.append_nal(nal)?;
            *tail = remaining;
        }
        Ok(())
    }
}

fn decoder_configuration(payload: &[u8]) -> Result<&[u8], AppleH264StreamError> {
    // Four Apple bytes precede the VisualSampleEntry box. Its 78 fixed
    // bytes follow the 8-byte box header, before the child boxes.
    let entry = payload.get(4..).ok_or(AppleH264StreamError::Payload)?;
    let (entry, _) = split_box(entry)?;
    if entry.kind != *b"avc1" {
        return Err(AppleH264StreamError::Payload);
    }
    let mut children = entry.body.get(78..).ok_or(AppleH264StreamError::Payload)?;
    while !children.is_empty() {
        let (child, remaining) = split_box(children)?;
        if child.kind == *b"avcC" {
            return Ok(child.body);
        }
        children = remaining;
    }
    Err(AppleH264StreamError::Payload)
}

struct SampleBox<'a> {
    kind: [u8; 4],
    body: &'a [u8],
}

fn split_box(bytes: &[u8]) -> Result<(SampleBox<'_>, &[u8]), AppleH264StreamError> {
    let [a, b, c, d, e, f, g, h, rest @ ..] = bytes else {
        return Err(AppleH264StreamError::Payload);
    };
    let len = u32::from_be_bytes([*a, *b, *c, *d]);
    let body_len = len.checked_sub(8).ok_or(AppleH264StreamError::Payload)? as usize;
    let (body, remaining) = rest
        .split_at_checked(body_len)
        .ok_or(AppleH264StreamError::Payload)?;
    Ok((
        SampleBox {
            kind: [*e, *f, *g, *h],
            body,
        },
        remaining,
    ))
}

fn record_max_ms(max: &mut Option<f32>, duration: Duration) {
    let ms = duration.as_secs_f32() * 1000.0;
    *max = Some(max.unwrap_or(0.0).max(ms));
}
