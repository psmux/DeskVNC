//! Apple's four-strip HEVC profile. Packet sequence numbers are per SSRC,
//! while decoding order and the reference-picture buffer span all four.
use std::time::{Duration, Instant};

use remote_core::Rect;
use remote_media_transport::RtpPacket;
use remote_video_hevc::{AccessUnit, DecodeError};

const LIMIT: usize = 8 * 1024 * 1024;

/// A complete strip in decoding order. Keep a single decoder for the display.
/// The final strip can extend below the visible rectangle.
pub struct HevcStrip {
    pub timestamp: u32,
    pub rect: Rect,
    pub coded_height: u16,
    pub order: u16,
    pub independent: bool,
    pub sample: Vec<u8>,
}

#[derive(Default)]
struct Assembly {
    source: Option<u32>,
    next: Option<u64>,
    timestamp: Option<u32>,
    damaged: bool,
    order: Option<u16>,
    fragment: Option<(usize, u8)>,
    bytes: Vec<u8>,
}

impl Assembly {
    fn append(&mut self, data: &[u8]) -> Result<(), DecodeError> {
        if data.len() > LIMIT - self.bytes.len() {
            return Err(DecodeError::Invalid);
        }
        self.bytes.extend_from_slice(data);
        Ok(())
    }

    fn unit(&mut self, nal: &[u8]) -> Result<(), DecodeError> {
        if nal.len() < 3 || nal[0] & 0x81 != 0 || nal[0] >> 1 >= 48 || nal[1] != 1 {
            return Err(DecodeError::Invalid);
        }
        self.append(&(nal.len() as u32).to_be_bytes())?;
        self.append(nal)
    }

    fn packet(&mut self, p: &[u8]) -> Result<(), DecodeError> {
        let [first, second, rest @ ..] = p else {
            return Err(DecodeError::Invalid);
        };
        if first & 0x81 != 0 || *second != 1 {
            return Err(DecodeError::Invalid);
        }
        let kind = first >> 1;
        let (fu, rest) = if kind == 49 {
            let (fu, rest) = rest.split_first().ok_or(DecodeError::Invalid)?;
            (Some(*fu), rest)
        } else {
            (None, rest)
        };
        let [hi, lo, body @ ..] = rest else {
            return Err(DecodeError::Invalid);
        };
        let order = u16::from_be_bytes([*hi, *lo]);
        if *self.order.get_or_insert(order) != order {
            return Err(DecodeError::Invalid);
        }
        if body.is_empty() || (self.fragment.is_some() && kind != 49) {
            return Err(DecodeError::Invalid);
        }
        match (kind, fu) {
            (48, _) => {
                let mut tail = body;
                while !tail.is_empty() {
                    let [hi, lo, rest @ ..] = tail else {
                        return Err(DecodeError::Invalid);
                    };
                    let (nal, next) = rest
                        .split_at_checked(u16::from_be_bytes([*hi, *lo]) as usize)
                        .ok_or(DecodeError::Invalid)?;
                    self.unit(nal)?;
                    tail = next;
                }
            }
            (49, Some(flags)) => {
                let t = flags & 63;
                if t >= 48 || flags & 0xc0 == 0xc0 {
                    return Err(DecodeError::Invalid);
                }
                if flags & 0x80 != 0 {
                    if self.fragment.is_some() {
                        return Err(DecodeError::Invalid);
                    }
                    self.fragment = Some((self.bytes.len(), t));
                    self.append(&[0, 0, 0, 0, t << 1, *second])?;
                }
                let (at, original) = self.fragment.ok_or(DecodeError::Invalid)?;
                if original != t {
                    return Err(DecodeError::Invalid);
                }
                self.append(body)?;
                if flags & 0x40 != 0 {
                    let len = (self.bytes.len() - at - 4) as u32;
                    self.bytes[at..at + 4].copy_from_slice(&len.to_be_bytes());
                    self.fragment = None;
                }
            }
            (0..=47, _) => {
                self.append(&((body.len() + 2) as u32).to_be_bytes())?;
                self.append(&p[..2])?;
                self.append(body)?;
            }
            _ => return Err(DecodeError::Invalid),
        }
        Ok(())
    }

    fn clear(&mut self) {
        self.bytes.clear();
        self.order = None;
        self.fragment = None;
        self.timestamp = None;
    }
}

// Retain only packets that arrive ahead of a known RTP sequence or DON.
const REORDER_WINDOW: Duration = Duration::from_millis(20);
const MAX_PENDING_PACKETS: usize = 256;
const MAX_PENDING_BYTES: usize = 2 * 1024 * 1024;

struct PendingPacket {
    source: u32,
    index: u64,
    timestamp: u32,
    marker: bool,
    order: u16,
    payload: Vec<u8>,
    deadline: Instant,
}

pub struct HevcStrips {
    size: (u16, u16),
    strips: [Assembly; 4],
    first_source: Option<u32>,
    next_order: Option<u16>,
    initialized: u8,
    pending: Vec<PendingPacket>,
    pending_bytes: usize,
    reordered_packets: u32,
    reorder_failures: u32,
}

impl HevcStrips {
    pub fn new(size: (u16, u16)) -> Self {
        Self {
            size,
            strips: Default::default(),
            first_source: None,
            next_order: None,
            initialized: 0,
            pending: Vec::new(),
            pending_bytes: 0,
            reordered_packets: 0,
            reorder_failures: 0,
        }
    }
    pub fn complete_display(&self) -> bool {
        self.initialized == 15
    }
    pub fn needs_keyframe(&self) -> bool {
        self.next_order.is_none()
    }
    pub fn first_source(&self) -> Option<u32> {
        self.first_source
            .or_else(|| self.strips.iter().find_map(|s| s.source))
    }
    pub fn discard(&mut self) {
        self.pending.clear();
        self.pending_bytes = 0;
        self.reset_prediction();
    }

    fn reset_prediction(&mut self) {
        self.next_order = None;
        self.initialized = 0;
        for s in &mut self.strips {
            s.clear();
            s.damaged = false;
            s.next = None;
        }
    }

    /// The caller authenticates each SSRC independently before calling this method.
    pub fn push(
        &mut self,
        source: u32,
        packet: RtpPacket<'_>,
    ) -> Result<Option<HevcStrip>, DecodeError> {
        self.push_at(source, packet, Instant::now())
    }

    /// Drain ready packets with poll_ready before reading more datagrams.
    pub fn push_at(
        &mut self,
        source: u32,
        packet: RtpPacket<'_>,
        now: Instant,
    ) -> Result<Option<HevcStrip>, DecodeError> {
        if packet.payload_type != 100 {
            return Err(DecodeError::Invalid);
        }
        let offset = if packet.payload.first().map(|b| b >> 1) == Some(49) {
            3
        } else {
            2
        };
        let order = packet
            .payload
            .get(offset..offset + 2)
            .ok_or(DecodeError::Invalid)?;
        let order = u16::from_be_bytes([order[0], order[1]]);
        if self.ahead(source, packet.index, order) {
            if self.pending.len() >= MAX_PENDING_PACKETS
                || packet.payload.len() > MAX_PENDING_BYTES - self.pending_bytes
            {
                self.reorder_failures += 1;
                self.discard();
            } else {
                self.pending_bytes += packet.payload.len();
                self.pending.push(PendingPacket {
                    source,
                    index: packet.index,
                    timestamp: packet.timestamp,
                    marker: packet.marker,
                    order,
                    payload: packet.payload.to_vec(),
                    deadline: now + REORDER_WINDOW,
                });
                return Ok(None);
            }
        }
        if self
            .next_order
            .is_some_and(|expected| (order.wrapping_sub(expected) as i16) < 0)
        {
            return Ok(None);
        }
        self.assemble(source, packet)
    }

    fn ahead(&self, source: u32, index: u64, order: u16) -> bool {
        let Some(expected) = self.next_order else {
            return false;
        };
        let sequence = self
            .strips
            .iter()
            .find(|s| s.source == Some(source))
            .and_then(|s| s.next);
        let distance = order.wrapping_sub(expected) as i16;
        distance > 0 || (distance == 0 && sequence.is_some_and(|next| index > next))
    }

    pub fn take_reorder_counts(&mut self) -> (u32, u32) {
        (
            std::mem::take(&mut self.reordered_packets),
            std::mem::take(&mut self.reorder_failures),
        )
    }

    pub fn reorder_deadline(&self) -> Option<Instant> {
        self.pending.iter().map(|p| p.deadline).min()
    }

    /// A timeout with no further traffic must still request a keyframe.
    pub fn poll_ready(&mut self, now: Instant) -> Result<Option<HevcStrip>, DecodeError> {
        loop {
            let ready = self
                .pending
                .iter()
                .position(|p| !self.ahead(p.source, p.index, p.order));
            let Some(index) = ready else {
                if self
                    .reorder_deadline()
                    .is_some_and(|deadline| now >= deadline)
                {
                    self.reorder_failures += 1;
                    // The missing picture is gone. An IDR already in the
                    // window can start the next chain without another PLI.
                    self.reset_prediction();
                    continue;
                }
                return Ok(None);
            };
            let p = self.pending.remove(index);
            self.pending_bytes -= p.payload.len();
            if self
                .next_order
                .is_some_and(|expected| (p.order.wrapping_sub(expected) as i16) < 0)
            {
                continue;
            }
            let packet = RtpPacket {
                index: p.index,
                timestamp: p.timestamp,
                payload_type: 100,
                marker: p.marker,
                payload: &p.payload,
            };
            self.reordered_packets += u32::from(self.next_order.is_some());
            if let Some(strip) = self.assemble(p.source, packet)? {
                return Ok(Some(strip));
            }
        }
    }

    fn assemble(
        &mut self,
        source: u32,
        packet: RtpPacket<'_>,
    ) -> Result<Option<HevcStrip>, DecodeError> {
        let index = self
            .strips
            .iter()
            .position(|s| s.source == Some(source))
            .or_else(|| self.strips.iter().position(|s| s.source.is_none()))
            .ok_or(DecodeError::Invalid)?;
        let s = &mut self.strips[index];
        s.source = Some(source);
        if s.next.is_some_and(|next| packet.index < next) {
            return Ok(None);
        }
        let gap = s.next.is_some_and(|next| packet.index != next);
        s.next = packet.index.checked_add(1);
        if s.timestamp.is_some_and(|ts| ts != packet.timestamp) || gap {
            self.next_order = None;
            self.initialized = 0;
            s.clear();
        }
        if s.timestamp.is_none() {
            s.damaged = gap;
            s.timestamp = Some(packet.timestamp);
        }
        if !s.damaged && s.packet(packet.payload).is_err() {
            s.damaged = true;
            self.next_order = None;
            self.initialized = 0;
        }
        if !packet.marker {
            return Ok(None);
        }
        if s.damaged || s.fragment.is_some() {
            s.clear();
            self.next_order = None;
            self.initialized = 0;
            return Ok(None);
        }
        let order = s.order.take().ok_or(DecodeError::Invalid)?;
        let sample = std::mem::take(&mut s.bytes);
        s.clear();
        let height = (self.size.1 / 4).next_multiple_of(16);
        let unit = AccessUnit::parse(&sample, (self.size.0, height))?;
        let independent = unit.independent();
        if independent {
            if self.first_source.is_some_and(|ssrc| ssrc != source) {
                return Err(DecodeError::Invalid);
            }
            self.first_source = Some(source);
            self.initialized = 0;
        } else if self.next_order != Some(order) {
            self.next_order = None;
            self.initialized = 0;
            return Ok(None);
        }
        let strip = source.wrapping_sub(self.first_source.ok_or(DecodeError::Invalid)?);
        if strip >= 4 {
            return Err(DecodeError::Invalid);
        }
        let y = height
            .checked_mul(strip as u16)
            .ok_or(DecodeError::Invalid)?;
        let visible = self
            .size
            .1
            .checked_sub(y)
            .ok_or(DecodeError::Invalid)?
            .min(height);
        if visible == 0 {
            return Err(DecodeError::Invalid);
        }
        self.next_order = Some(order.wrapping_add(1));
        self.initialized |= 1 << strip;
        Ok(Some(HevcStrip {
            timestamp: packet.timestamp,
            rect: Rect::new(0, y, self.size.0, visible),
            coded_height: height,
            order,
            independent,
            sample,
        }))
    }
}
