//! AES_256_CM_HMAC_SHA1_80, with no MKI and key derivation rate zero
//! (RFC 3711 and RFC 6188). Each context is bound to one negotiated SSRC.

use aes::Aes256;
use cipher::{KeyInit, KeyIvInit, StreamCipher};
use ctr::Ctr128BE;
use hmac::{Hmac, Mac};
use sha1::Sha1;
use zeroize::Zeroizing;

const TAG_LEN: usize = 10;
const MAX_DATAGRAM: usize = u16::MAX as usize;
const RTCP_ENCRYPTED: u32 = 1 << 31;
const MAX_RTP_INDEX: u64 = (1 << 48) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SrtpError {
    #[error("malformed media packet")]
    Malformed,
    #[error("unexpected media source")]
    WrongSource,
    #[error("media authentication failed")]
    Authentication,
    #[error("media packet is a duplicate or outside the replay window")]
    Replay,
    #[error("media packet index exhausted")]
    IndexExhausted,
}

struct Keys {
    cipher: Zeroizing<[u8; 32]>,
    auth: Zeroizing<[u8; 20]>,
    salt: Zeroizing<[u8; 14]>,
}

impl Keys {
    fn derive(master: &[u8; 46], label: u8) -> Self {
        Self {
            cipher: derive(master, label),
            auth: derive(master, label + 1),
            salt: derive(master, label + 2),
        }
    }

    fn mac(&self, packet: &[u8]) -> Hmac<Sha1> {
        let mut mac =
            Hmac::<Sha1>::new_from_slice(self.auth.as_ref()).expect("fixed HMAC key size");
        mac.update(packet);
        mac
    }

    fn crypt(&self, ssrc: u32, index: u64, payload: &mut [u8]) {
        let mut iv = Zeroizing::new([0; 16]);
        iv[..14].copy_from_slice(self.salt.as_ref());
        for (byte, value) in iv[4..8].iter_mut().zip(ssrc.to_be_bytes()) {
            *byte ^= value;
        }
        for (byte, value) in iv[8..14].iter_mut().zip(&index.to_be_bytes()[2..]) {
            *byte ^= value;
        }
        Ctr128BE::<Aes256>::new((&*self.cipher).into(), (&*iv).into()).apply_keystream(payload);
    }
}

fn derive<const N: usize>(master: &[u8; 46], label: u8) -> Zeroizing<[u8; N]> {
    // RFC 3711 §4.3.3: for kdr=0, key_id is label || 0 (six bytes).
    let mut iv = Zeroizing::new([0; 16]);
    iv[..14].copy_from_slice(&master[32..]);
    iv[7] ^= label;
    let mut output = Zeroizing::new([0; N]);
    Ctr128BE::<Aes256>::new_from_slices(&master[..32], iv.as_ref())
        .expect("fixed SRTP master key and IV sizes")
        .apply_keystream(output.as_mut());
    output
}

#[derive(Default)]
struct ReplayWindow {
    highest: Option<u64>,
    seen: u64,
}

impl ReplayWindow {
    fn check(&self, index: u64) -> Result<(), SrtpError> {
        if let Some(distance) = self.highest.and_then(|highest| highest.checked_sub(index)) {
            if distance >= u64::BITS.into() || self.seen & (1 << distance) != 0 {
                return Err(SrtpError::Replay);
            }
        }
        Ok(())
    }

    fn accept(&mut self, index: u64) {
        match self.highest {
            Some(highest) if index <= highest => self.seen |= 1 << (highest - index),
            Some(highest) => {
                let distance = (index - highest).min(u64::BITS.into());
                self.seen = self.seen.checked_shl(distance as u32).unwrap_or(0) | 1;
                self.highest = Some(index);
            }
            None => {
                self.seen = 1;
                self.highest = Some(index);
            }
        }
    }

    fn estimate_rtp_index(&self, sequence: u16) -> Result<u64, SrtpError> {
        let Some(highest) = self.highest else {
            return Ok(sequence.into());
        };
        // RFC 3711 §3.3.1: choose the sequence in the closest rollover epoch.
        let difference = sequence.wrapping_sub(highest as u16) as i16;
        let index = highest
            .checked_add_signed(difference.into())
            .ok_or(SrtpError::Replay)?;
        if index > MAX_RTP_INDEX {
            return Err(SrtpError::IndexExhausted);
        }
        Ok(index)
    }
}

/// A successfully authenticated RTP packet, borrowing the decrypted datagram.
#[derive(Debug)]
pub struct RtpPacket<'a> {
    pub index: u64,
    pub timestamp: u32,
    pub payload_type: u8,
    pub marker: bool,
    pub payload: &'a [u8],
}

/// Receive SRTP using the fresh, remote-to-local master key of one media leg.
pub struct SrtpReceiver {
    ssrc: Option<u32>,
    keys: Keys,
    replay: ReplayWindow,
}

impl SrtpReceiver {
    /// `master` is the 32-byte master key followed by the 14-byte master salt.
    pub fn new(master: &[u8; 46], ssrc: u32) -> Self {
        Self {
            ssrc: Some(ssrc),
            keys: Keys::derive(master, 0),
            replay: ReplayWindow::default(),
        }
    }

    /// Bind the stream to the first successfully authenticated source.
    pub fn discover(master: &[u8; 46]) -> Self {
        Self {
            ssrc: None,
            keys: Keys::derive(master, 0),
            replay: ReplayWindow::default(),
        }
    }

    pub fn source(&self) -> Option<u32> {
        self.ssrc
    }

    /// Authenticate and decrypt the datagram in place. Packets may arrive out
    /// of order within the 64-packet replay window. Delivery order is a caller
    /// concern. The buffer may be modified on an authenticated format error.
    pub fn open<'a>(&mut self, datagram: &'a mut [u8]) -> Result<RtpPacket<'a>, SrtpError> {
        if !(12 + TAG_LEN..=MAX_DATAGRAM).contains(&datagram.len()) {
            return Err(SrtpError::Malformed);
        }
        let (packet, tag) = datagram.split_at_mut(datagram.len() - TAG_LEN);
        if packet[0] >> 6 != 2 {
            return Err(SrtpError::Malformed);
        }
        let source = read_u32(&packet[8..12]);
        if self.ssrc.is_some_and(|expected| expected != source) {
            return Err(SrtpError::WrongSource);
        }
        let index = self
            .replay
            .estimate_rtp_index(u16::from_be_bytes([packet[2], packet[3]]))?;
        self.replay.check(index)?;
        let payload_start = rtp_payload_start(packet)?;
        let mut mac = self.keys.mac(packet);
        mac.update(&((index >> 16) as u32).to_be_bytes());
        mac.verify_truncated_left(tag)
            .map_err(|_| SrtpError::Authentication)?;

        let timestamp = read_u32(&packet[4..8]);
        let payload_type = packet[1] & 0x7f;
        let marker = packet[1] & 0x80 != 0;
        let padded = packet[0] & 0x20 != 0;
        let payload = &mut packet[payload_start..];
        self.ssrc = Some(source);
        self.keys.crypt(source, index, payload);
        self.replay.accept(index);
        let payload = if padded {
            let pad_len = usize::from(*payload.last().ok_or(SrtpError::Malformed)?);
            if pad_len == 0 || pad_len > payload.len() {
                return Err(SrtpError::Malformed);
            }
            &payload[..payload.len() - pad_len]
        } else {
            payload
        };
        Ok(RtpPacket {
            index,
            timestamp,
            payload_type,
            marker,
            payload,
        })
    }
}

fn rtp_payload_start(packet: &[u8]) -> Result<usize, SrtpError> {
    let mut offset = 12 + usize::from(packet[0] & 0x0f) * 4;
    if packet[0] & 0x10 != 0 {
        let extension = packet.get(offset..offset + 4).ok_or(SrtpError::Malformed)?;
        let words = u16::from_be_bytes([extension[2], extension[3]]);
        offset += 4 + usize::from(words) * 4;
    }
    if offset > packet.len() {
        return Err(SrtpError::Malformed);
    }
    Ok(offset)
}

/// Authenticate RTCP reports using the remote-to-local master key and a
/// replay window independent of the corresponding RTP packets.
pub struct SrtcpReceiver {
    ssrc: Option<u32>,
    keys: Keys,
    replay: ReplayWindow,
}

impl SrtcpReceiver {
    pub fn new(master: &[u8; 46], ssrc: u32) -> Self {
        Self {
            ssrc: Some(ssrc),
            keys: Keys::derive(master, 3),
            replay: ReplayWindow::default(),
        }
    }

    /// Bind to the first successfully authenticated and framed report.
    pub fn discover(master: &[u8; 46]) -> Self {
        Self {
            ssrc: None,
            keys: Keys::derive(master, 3),
            replay: ReplayWindow::default(),
        }
    }

    pub fn source(&self) -> Option<u32> {
        self.ssrc
    }

    pub fn open<'a>(&mut self, datagram: &'a mut [u8]) -> Result<&'a [u8], SrtpError> {
        if !(8 + 4 + TAG_LEN..=MAX_DATAGRAM).contains(&datagram.len()) {
            return Err(SrtpError::Malformed);
        }
        let (authenticated, tag) = datagram.split_at_mut(datagram.len() - TAG_LEN);
        let packet_len = authenticated.len() - 4;
        let trailer = read_u32(&authenticated[packet_len..]);
        let index = u64::from(trailer & !RTCP_ENCRYPTED);
        let source = read_u32(&authenticated[4..8]);
        if self.ssrc.is_some_and(|expected| expected != source) {
            return Err(SrtpError::WrongSource);
        }
        self.replay.check(index)?;
        self.keys
            .mac(authenticated)
            .verify_truncated_left(tag)
            .map_err(|_| SrtpError::Authentication)?;
        let packet = &mut authenticated[..packet_len];
        if trailer & RTCP_ENCRYPTED != 0 {
            self.keys.crypt(source, index, &mut packet[8..]);
        }
        validate_rtcp(packet)?;
        self.ssrc = Some(source);
        self.replay.accept(index);
        Ok(packet)
    }
}

/// Protect RTCP reports with a fresh local-to-remote master key. Create one
/// sender per negotiated leg. Recreating it requires a new master key to
/// keep packet indices and AES counter inputs unique.
pub struct SrtcpSender {
    ssrc: u32,
    keys: Keys,
    next_index: u32,
}

impl SrtcpSender {
    pub fn new(master: &[u8; 46], ssrc: u32) -> Self {
        Self {
            ssrc,
            keys: Keys::derive(master, 3),
            next_index: 0,
        }
    }

    /// Encrypt and authenticate one complete RTCP datagram, which may contain
    /// several reports. The first report must carry this sender's SSRC.
    pub fn seal(&mut self, packet: &[u8]) -> Result<Vec<u8>, SrtpError> {
        if packet.len() > MAX_DATAGRAM - 4 - TAG_LEN {
            return Err(SrtpError::Malformed);
        }
        validate_rtcp(packet)?;
        if read_u32(&packet[4..8]) != self.ssrc {
            return Err(SrtpError::WrongSource);
        }
        if self.next_index >= RTCP_ENCRYPTED {
            return Err(SrtpError::IndexExhausted);
        }
        let mut out = Vec::with_capacity(packet.len() + 4 + TAG_LEN);
        out.extend_from_slice(packet);
        self.keys
            .crypt(self.ssrc, self.next_index.into(), &mut out[8..]);
        out.extend_from_slice(&(self.next_index | RTCP_ENCRYPTED).to_be_bytes());
        let tag = self.keys.mac(&out).finalize().into_bytes();
        out.extend_from_slice(&tag[..TAG_LEN]);
        self.next_index += 1;
        Ok(out)
    }
}

fn validate_rtcp(mut packet: &[u8]) -> Result<(), SrtpError> {
    if packet.len() < 8 {
        return Err(SrtpError::Malformed);
    }
    let mut min_len = 8;
    while !packet.is_empty() {
        let [flags, kind, hi, lo, ..] = packet else {
            return Err(SrtpError::Malformed);
        };
        let len = (usize::from(u16::from_be_bytes([*hi, *lo])) + 1) * 4;
        if flags >> 6 != 2 || !(192..=223).contains(kind) || len < min_len || len > packet.len() {
            return Err(SrtpError::Malformed);
        }
        if flags & 0x20 != 0
            && (len != packet.len()
                || packet[len - 1] == 0
                || usize::from(packet[len - 1]) > len - min_len)
        {
            return Err(SrtpError::Malformed);
        }
        packet = &packet[len..];
        min_len = 4;
    }
    Ok(())
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes.try_into().expect("four header bytes"))
}
