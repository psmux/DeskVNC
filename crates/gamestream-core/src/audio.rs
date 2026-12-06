use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use anyhow::Result;
use remote_core::{events::AudioPacket, stats::GameStreamAudioStats, SessionEvent};
use rusty_opus::OpusDecoder;
use std::{
    sync::{mpsc::SyncSender, Arc, Mutex},
    time::Duration,
};
use tokio::{net::UdpSocket, sync::mpsc, time::Instant};

const SAMPLES: usize = 240; // Negotiated 5 ms at 48 kHz, per channel.
const REORDER: u16 = 3;

pub(crate) async fn receive(
    socket: Arc<UdpSocket>,
    key: [u8; 16],
    key_id: u32,
    encrypted: bool,
    output: Option<SyncSender<AudioPacket>>,
    events: mpsc::Sender<SessionEvent>,
    published: Arc<Mutex<GameStreamAudioStats>>,
) -> Result<()> {
    let mut audio = Audio {
        decoder: OpusDecoder::new(48000, 2)
            .map_err(|e| anyhow::anyhow!("Opus initialization failed: {e}"))?,
        crypto: encrypted.then_some((key, key_id)),
        next: None,
        pending: Vec::with_capacity(REORDER.into()),
        deadline: None,
        last_arrival: None,
        scratch: [0.; SAMPLES * 2],
        stats: GameStreamAudioStats::default(),
    };
    let mut datagram = [0; 2048];
    let mut delivery_drops = 0;
    loop {
        let mut emit = |packet: AudioPacket| {
            let delivered = match &output {
                Some(output) => output.try_send(packet).is_ok(),
                None => events.try_send(SessionEvent::Audio(packet)).is_ok(),
            };
            if !delivered {
                delivery_drops += 1;
            }
        };
        let read = socket.recv(&mut datagram);
        let count = if let Some(deadline) = audio.deadline {
            tokio::time::timeout_at(deadline, read)
                .await
                .ok()
                .transpose()?
        } else {
            Some(read.await?)
        };
        match count {
            Some(n) if n < datagram.len() => audio.receive(&mut datagram[..n], &mut emit),
            Some(_) => audio.stats.invalid_packets += 1,
            None => audio.flush(&mut emit),
        }
        let mut stats = audio.stats;
        stats.delivery_drops = delivery_drops;
        *published.lock().expect("audio statistics") = stats;
    }
}

struct Pending {
    sequence: u16,
    timestamp: u32,
    payload: Vec<u8>,
}

struct Audio {
    decoder: OpusDecoder,
    crypto: Option<([u8; 16], u32)>,
    next: Option<u16>,
    pending: Vec<Pending>,
    deadline: Option<Instant>,
    last_arrival: Option<Instant>,
    scratch: [f32; SAMPLES * 2],
    stats: GameStreamAudioStats,
}

impl Audio {
    fn receive(&mut self, data: &mut [u8], emit: &mut impl FnMut(AudioPacket)) {
        let Some((header, payload)) = data.split_at_mut_checked(12) else {
            self.stats.invalid_packets += 1;
            return;
        };
        if header[1] == 127 {
            return;
        } // Reed-Solomon parity uses a separate payload type.
        if header[0] != 0x80 || header[1] != 97 || payload.is_empty() {
            self.stats.invalid_packets += 1;
            return;
        }
        let now = Instant::now();
        if let Some(previous) = self.last_arrival.replace(now) {
            self.stats.max_receive_gap_ms = self
                .stats
                .max_receive_gap_ms
                .max((now - previous).as_secs_f32() * 1000.);
        }
        self.stats.data_packets += 1;
        let seq = u16::from_be_bytes([header[2], header[3]]);
        let timestamp = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
        let payload = if let Some((key, base)) = self.crypto {
            // Sunshine puts the per-packet counter in the first four bytes of the
            // CBC IV in network order. The remaining twelve bytes are zero.
            let counter = base.wrapping_add(u32::from(seq));
            let iv = (u128::from(counter) << 96).to_be_bytes();
            let Ok(clear) = cbc::Decryptor::<aes::Aes128>::new(&key.into(), &iv.into())
                .decrypt_padded_mut::<Pkcs7>(payload)
            else {
                self.stats.invalid_packets += 1;
                return;
            };
            clear
        } else {
            payload
        };
        if payload.is_empty() {
            self.stats.invalid_packets += 1;
            return;
        }
        self.stats.payload_bytes += payload.len() as u64;
        let next = *self.next.get_or_insert(seq);
        let gap = seq.wrapping_sub(next);
        if gap > i16::MAX as u16 || self.pending.iter().any(|p| p.sequence == seq) {
            return;
        }
        if gap == 0 {
            self.play(payload, timestamp, emit);
            self.next = Some(seq.wrapping_add(1));
            self.drain_ready(emit);
        } else {
            self.pending.push(Pending {
                sequence: seq,
                timestamp,
                payload: payload.to_vec(),
            });
            self.deadline
                .get_or_insert_with(|| Instant::now() + Duration::from_millis(15));
            if gap >= REORDER {
                self.flush(emit);
            }
        }
    }

    fn drain_ready(&mut self, emit: &mut impl FnMut(AudioPacket)) {
        while let Some(index) = self
            .pending
            .iter()
            .position(|p| Some(p.sequence) == self.next)
        {
            let frame = self.pending.swap_remove(index);
            self.play(&frame.payload, frame.timestamp, emit);
            self.next = Some(frame.sequence.wrapping_add(1));
        }
        if self.pending.is_empty() {
            self.deadline = None;
        }
    }

    fn flush(&mut self, emit: &mut impl FnMut(AudioPacket)) {
        let Some(next) = self.next else {
            return;
        };
        let Some(frame) = self
            .pending
            .iter()
            .min_by_key(|p| p.sequence.wrapping_sub(next))
        else {
            return;
        };
        let gap = frame.sequence.wrapping_sub(next);
        let timestamp = frame.timestamp;
        self.next = Some(frame.sequence);
        self.stats.missing_packets += u64::from(gap);
        // Long outages skip stale time instead of manufacturing a burst of PCM.
        if gap <= REORDER {
            for n in (1..=gap).rev() {
                self.play(&[], timestamp.wrapping_sub(u32::from(n) * 5), emit);
            }
        }
        self.drain_ready(emit);
    }

    fn play(&mut self, payload: &[u8], timestamp_ms: u32, emit: &mut impl FnMut(AudioPacket)) {
        if let Ok(SAMPLES) = self.decoder.decode(payload, SAMPLES, &mut self.scratch) {
            if payload.is_empty() {
                self.stats.concealed_packets += 1;
            } else {
                self.stats.decoded_packets += 1;
            }
            let pcm = self
                .scratch
                .iter()
                .map(|value| (value * 32768.).round() as i16)
                .collect();
            emit(AudioPacket {
                pcm,
                sample_rate: 48000,
                channels: 2,
                timestamp_ms,
            });
        } else {
            self.stats.invalid_packets += 1;
        }
    }
}
