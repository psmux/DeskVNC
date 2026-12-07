use crate::rtsp;
use anyhow::{bail, ensure, Context, Result};
use remote_core::{
    ClientCommand, DecodedRect, Rect, RectPayload, SessionEvent, SessionState, SessionStats,
};
use ring::aead::{Aad, LessSafeKey, Nonce, Tag, UnboundKey, AES_128_GCM};
use starfire_core::{
    control::{ControlChannel, ControlEvent},
    video::{reassembly::Depacketizer, Codec},
};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, sync::mpsc};
use tokio_util::sync::CancellationToken;

fn cipher(key: &[u8; 16]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_128_GCM, key).expect("AES-128 key length"))
}

struct Control {
    channel: ControlChannel,
    key: LessSafeKey,
    sequence: u32,
}
impl Control {
    fn send(&mut self, kind: u16, payload: &[u8]) -> Result<()> {
        let seq = self.sequence;
        self.sequence = seq
            .checked_add(1)
            .context("GameStream control sequence exhausted")?;
        let mut iv = [0; 12];
        iv[..4].copy_from_slice(&seq.to_le_bytes());
        iv[10..].copy_from_slice(b"CC");
        let mut msg = Vec::with_capacity(28 + payload.len());
        msg.extend_from_slice(&1u16.to_le_bytes());
        msg.extend_from_slice(&((24 + payload.len()) as u16).to_le_bytes());
        msg.extend_from_slice(&seq.to_le_bytes());
        msg.resize(24, 0);
        msg.extend_from_slice(&kind.to_le_bytes());
        msg.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        msg.extend_from_slice(payload);
        let tag = self
            .key
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(iv),
                Aad::empty(),
                &mut msg[24..],
            )
            .map_err(|_| anyhow::anyhow!("GameStream control encryption failed"))?;
        msg[8..24].copy_from_slice(tag.as_ref());
        self.channel.send(0, &msg)?;
        Ok(())
    }
}

fn control_loop(
    addr: SocketAddr,
    token: u32,
    key: [u8; 16],
    stop: CancellationToken,
    idr: Arc<AtomicBool>,
    mut input: crate::input::Input,
    mut commands: mpsc::Receiver<ClientCommand>,
) -> Result<()> {
    let channel = ControlChannel::connect(addr, token, 1, 0, Duration::from_secs(5))?;
    let mut ctl = Control {
        channel,
        key: cipher(&key),
        sequence: 0,
    };
    ctl.send(0x0302, &[0, 0])?;
    ctl.send(0x0307, &[0])?;
    let mut ping = Instant::now();
    loop {
        let mut send_input = |packet: Vec<u8>| {
            // The input encoder includes the type. send() supplies the encrypted
            // control header, followed by the NV input length and body.
            ctl.send(starfire_core::input::CTRL_TYPE_INPUT, &packet[2..])
        };
        if stop.is_cancelled() {
            input.apply(ClientCommand::ReleaseAllKeys, &mut send_input)?;
            return Ok(());
        }
        for _ in 0..64 {
            let Ok(command) = commands.try_recv() else {
                break;
            };
            input.apply(command, &mut send_input)?;
        }
        if ping.elapsed() >= Duration::from_millis(100) {
            ctl.send(0x0200, &[4, 0, 0, 0, 0, 0, 0, 0])?;
            ping = Instant::now();
            if idr.swap(false, Ordering::Relaxed) {
                ctl.send(0x0302, &[0, 0])?;
            }
        }
        if matches!(ctl.channel.poll()?, Some(ControlEvent::Disconnected)) {
            bail!("Sunshine closed the control channel");
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn clear_video<'a>(key: &LessSafeKey, packet: &'a mut [u8]) -> Option<&'a [u8]> {
    let (header, data) = packet.split_at_mut_checked(32)?;
    let nonce = Nonce::assume_unique_for_key(header[..12].try_into().ok()?);
    let tag = Tag::from(<[u8; 16]>::try_from(&header[16..]).ok()?);
    key.open_in_place_separate_tag(nonce, Aad::empty(), tag, data, 0..)
        .ok()
        .map(|data| &*data)
}

async fn ping(socket: &UdpSocket, token: &[u8; 16], seq: u32) -> Result<()> {
    let mut data = [0; 20];
    data[..16].copy_from_slice(token);
    data[16..].copy_from_slice(&seq.to_be_bytes());
    socket.send(&data).await?;
    Ok(())
}

pub(crate) struct Session {
    pub key: [u8; 16],
    pub key_id: u32,
    pub hevc: bool,
    pub size: (u16, u16),
    pub view_only: bool,
    pub audio_output: Option<std::sync::mpsc::SyncSender<remote_core::events::AudioPacket>>,
}

pub(crate) async fn play(
    addr: SocketAddr,
    session: Session,
    events: &mpsc::Sender<SessionEvent>,
    force_idr: Arc<AtomicBool>,
    commands: mpsc::Receiver<ClientCommand>,
) -> Result<()> {
    let Session {
        key,
        key_id,
        hevc,
        size,
        view_only,
        audio_output,
    } = session;
    ensure!(
        addr.is_ipv4(),
        "This Sunshine client currently requires IPv4"
    );
    let video = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket2::SockRef::from(&video).set_recv_buffer_size(4 * 1024 * 1024)?;
    let audio = Arc::new(UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?);
    let streams = rtsp::negotiate(
        addr,
        video.local_addr()?.port(),
        audio.local_addr()?.port(),
        &key,
        size,
        hevc,
    )
    .await?;
    video.connect((addr.ip(), streams.video.port)).await?;
    audio.connect((addr.ip(), streams.audio.port)).await?;
    let stop = CancellationToken::new();
    let _stop_on_drop = stop.clone().drop_guard();
    let control_addr = SocketAddr::new(addr.ip(), streams.control);
    let idr = force_idr.clone();
    let mut control = tokio::task::spawn_blocking(move || {
        control_loop(
            control_addr,
            streams.token,
            key,
            stop,
            idr,
            crate::input::Input::new(size, view_only),
            commands,
        )
    });
    let codec = cipher(&key);
    let mut assembler =
        Depacketizer::new(if hevc { Codec::Hevc } else { Codec::H264 }).gate_on_keyframes(true);
    let rect = Rect::new(0, 0, size.0, size.1);
    let mut connected = false;
    let mut timer = tokio::time::interval(Duration::from_millis(200));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut seq = 0u32;
    let mut packets = [0; 2048];
    let audio_stats = Arc::new(std::sync::Mutex::new(Default::default()));
    let mut audio_task = tokio::task::JoinSet::new();
    audio_task.spawn(crate::audio::receive(
        audio.clone(),
        key,
        key_id,
        streams.encrypt_audio,
        audio_output,
        events.clone(),
        audio_stats.clone(),
    ));
    let mut sampled_audio_bytes = 0;
    let mut bytes = 0u64;
    let mut sampled_bytes = 0u64;
    let mut frames = 0u32;
    let mut sample = Instant::now();
    let mut last_frame = Instant::now();
    loop {
        let n = tokio::select! {
            result = &mut control => { result??; return Ok(()); }
            _ = timer.tick() => {
                if !connected && hevc && last_frame.elapsed() >= Duration::from_secs(12) {
                    return Err(crate::VideoNegotiationFailure("No decodable HEVC keyframe").into());
                }
                ensure!(last_frame.elapsed() < Duration::from_secs(12),
                    "Timed out waiting for a decodable Sunshine frame");
                seq = seq.wrapping_add(1);
                ping(&video, &streams.video.ping, seq).await?;
                ping(&audio, &streams.audio.ping, seq).await?;
                if connected && sample.elapsed() >= Duration::from_secs(1) {
                    let mut audio = *audio_stats.lock().expect("audio statistics");
                    audio.payload_kbps = 0.008 * (audio.payload_bytes - sampled_audio_bytes) as f32 / sample.elapsed().as_secs_f32();
                    sampled_audio_bytes = audio.payload_bytes;
                    let stats = SessionStats {
                        gamestream_audio: Some(audio),
                        fps: frames as f32 / sample.elapsed().as_secs_f32(),
                        bytes_received: bytes,
                        throughput_bps: 8.0 * (bytes - sampled_bytes) as f64 / sample.elapsed().as_secs_f64(),
                        ..Default::default()
                    };
                    let _ = events.try_send(SessionEvent::Stats(stats));
                    sample = Instant::now();
                    frames = 0;
                    sampled_bytes = bytes;
                }
                continue;
            }
            Some(result) = audio_task.join_next() => { result??; return Ok(()); }
            result = video.recv(&mut packets) => result?,
        };
        bytes = bytes.saturating_add(n as u64);
        if n == packets.len() {
            continue;
        }
        let packet = &mut packets[..n];
        let data = if streams.encrypt_video {
            let Some(data) = clear_video(&codec, packet) else {
                continue;
            };
            data
        } else {
            packet
        };
        if data.len() < 40 || data[0] != 0x90 {
            continue;
        }

        let unit = assembler.push(data);
        if assembler.take_loss().is_some() {
            force_idr.store(true, Ordering::Relaxed);
        }
        let Some(unit) = unit else { continue };
        // A wire keyframe flag alone cannot establish geometry or restart a
        // decoder. The presentation adapter checks every AU before decoding.
        let keyframe = unit.is_keyframe
            && if hevc {
                remote_video_decode::hevc::HevcAnnexB::parse(&unit.data, size)
                    .is_ok_and(|au| au.independent())
            } else {
                remote_video_decode::H264AccessUnit::parse(&unit.data, size)
                    .is_ok_and(|au| au.can_start_decoder())
            };
        if (!connected || unit.is_keyframe) && !keyframe {
            assembler.require_keyframe();
            force_idr.store(true, Ordering::Relaxed);
            continue;
        }
        if !connected {
            events
                .send(SessionEvent::DesktopResize {
                    width: rect.width,
                    height: rect.height,
                })
                .await?;
            events
                .send(SessionEvent::StateChanged(SessionState::Connected))
                .await?;
            connected = true;
        }
        let update = if hevc {
            SessionEvent::Protocol(remote_core::events::ProtocolEvent::GameStreamHevc {
                size,
                data: unit.data,
            })
        } else {
            SessionEvent::FramebufferUpdate {
                damage: rect,
                rects: vec![DecodedRect {
                    rect,
                    payload: RectPayload::H264 {
                        data: unit.data,
                        flags: 0,
                        context_id: 0,
                        reset: false,
                        keyframe,
                    },
                }],
            }
        };
        match events.try_send(update) {
            Ok(()) => {
                last_frame = Instant::now();
                frames += 1;
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                assembler.require_keyframe();
                force_idr.store(true, Ordering::Relaxed);
            }
            Err(mpsc::error::TrySendError::Closed(_)) => return Ok(()),
        }
    }
}

pub(crate) async fn address(host: &str, port: u16) -> Result<SocketAddr> {
    tokio::net::lookup_host((host, port))
        .await?
        .find(|a| matches!(a.ip(), IpAddr::V4(_)))
        .context("No IPv4 address for Sunshine host")
}
