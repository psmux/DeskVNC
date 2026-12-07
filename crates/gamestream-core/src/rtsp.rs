use anyhow::{bail, ensure, Context, Result};
use ring::aead::{self, Aad, LessSafeKey, Nonce, Tag};
use std::collections::BTreeMap;
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

pub(crate) struct Media {
    pub port: u16,
    pub ping: [u8; 16],
}
pub(crate) struct Streams {
    pub video: Media,
    pub audio: Media,
    pub control: u16,
    pub token: u32,
    pub encrypt_video: bool,
    pub encrypt_audio: bool,
}

struct Rtsp {
    addr: SocketAddr,
    seq: u32,
    session: Option<String>,
    key: LessSafeKey,
    last_host_seq: Option<u32>,
}
struct Reply {
    headers: BTreeMap<String, String>,
    body: String,
}
fn nonce(seq: u32, side: u8) -> Nonce {
    let mut iv = [0; 12];
    iv[..4].copy_from_slice(&seq.to_le_bytes());
    iv[10..].copy_from_slice(&[side, b'R']);
    Nonce::assume_unique_for_key(iv)
}

impl Rtsp {
    fn seal(&self, mut plain: Vec<u8>) -> Result<Vec<u8>> {
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce(self.seq, b'C'), Aad::empty(), &mut plain)
            .map_err(|_| anyhow::anyhow!("Could not encrypt RTSP request"))?;
        let mut wire = Vec::with_capacity(24 + plain.len());
        wire.extend_from_slice(&(0x80000000 | plain.len() as u32).to_be_bytes());
        wire.extend_from_slice(&self.seq.to_be_bytes());
        wire.extend_from_slice(tag.as_ref());
        wire.extend_from_slice(&plain);
        Ok(wire)
    }

    fn open<'a>(&mut self, wire: &'a mut [u8]) -> Result<&'a [u8]> {
        let (header, message) = wire
            .split_at_mut_checked(24)
            .context("Incomplete encrypted RTSP reply")?;
        let size = u32::from_be_bytes(header[..4].try_into()?);
        ensure!(
            size == 0x80000000 | message.len() as u32,
            "Invalid encrypted RTSP length"
        );
        let seq = u32::from_be_bytes(header[4..8].try_into()?);
        ensure!(
            self.last_host_seq.is_none_or(|last| last < seq),
            "Repeated RTSP sequence"
        );
        let tag = Tag::from(<[u8; 16]>::try_from(&header[8..])?);
        let plain = self
            .key
            .open_in_place_separate_tag(nonce(seq, b'H'), Aad::empty(), tag, message, 0..)
            .map_err(|_| anyhow::anyhow!("Invalid Sunshine RTSP authentication tag"))?;
        self.last_host_seq = Some(seq);
        Ok(plain)
    }
    async fn request(
        &mut self,
        method: &str,
        target: &str,
        headers: &str,
        body: &str,
    ) -> Result<Reply> {
        self.seq += 1;
        let session = self
            .session
            .as_ref()
            .map(|s| format!("Session: {s}\r\n"))
            .unwrap_or_default();
        let data = format!("{method} {target} RTSP/1.0\r\nCSeq: {}\r\nX-GS-ClientVersion: 14\r\n{session}{headers}Content-Length: {}\r\n\r\n{body}",self.seq,body.len());
        let wire = self.seal(data.into_bytes())?;
        let mut reply = tokio::time::timeout(Duration::from_secs(8), async {
            let mut socket = TcpStream::connect(self.addr).await?;
            socket.write_all(&wire).await?;
            let mut raw = Vec::new();
            socket.take(65537).read_to_end(&mut raw).await?;
            anyhow::Ok(raw)
        })
        .await
        .context("Sunshine RTSP timed out")??;
        ensure!(reply.len() <= 65536, "Oversized RTSP response");
        let text = std::str::from_utf8(self.open(&mut reply)?)?;
        let (head, body) = text
            .split_once("\r\n\r\n")
            .context("Incomplete RTSP response")?;
        let mut lines = head.lines();
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .context("Missing RTSP status")?;
        if status != "200" {
            if matches!(method, "ANNOUNCE" | "PLAY") {
                return Err(
                    crate::VideoNegotiationFailure("Sunshine rejected the video session").into(),
                );
            }
            bail!("Sunshine rejected RTSP {method}");
        }
        let mut headers = BTreeMap::new();
        for line in lines {
            let (k, v) = line.split_once(':').context("Invalid RTSP header")?;
            ensure!(
                headers
                    .insert(k.to_ascii_lowercase(), v.trim().to_owned())
                    .is_none(),
                "Duplicate RTSP header"
            );
        }
        ensure!(
            headers.get("cseq").and_then(|s| s.parse::<u32>().ok()) == Some(self.seq),
            "Unexpected RTSP sequence"
        );
        if let Some(len) = headers.get("content-length") {
            ensure!(len.parse::<usize>()? == body.len(), "Incomplete RTSP body");
        }
        Ok(Reply {
            headers,
            body: body.to_owned(),
        })
    }

    async fn setup(&mut self, name: &str, client_port: u16) -> Result<(u16, Reply)> {
        let transport = format!("Transport: unicast;X-GS-ClientPort={client_port}\r\n");
        let reply = self.request("SETUP", name, &transport, "").await?;
        let id = reply
            .headers
            .get("session")
            .context("Missing RTSP session")?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        ensure!(
            !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_graphic()),
            "Invalid RTSP session ID"
        );
        if let Some(previous) = &self.session {
            ensure!(previous == id, "RTSP session changed");
        }
        self.session = Some(id.to_owned());
        let port = reply
            .headers
            .get("transport")
            .and_then(|s| {
                s.split(';')
                    .find_map(|s| s.trim().strip_prefix("server_port="))
            })
            .and_then(|v| v.split('-').next()?.parse::<u16>().ok())
            .filter(|p| *p > 0)
            .context("Missing RTSP server port")?;
        Ok((port, reply))
    }

    async fn media(&mut self, name: &str, port: u16) -> Result<Media> {
        let (port, reply) = self.setup(name, port).await?;
        let ping = reply
            .headers
            .get("x-ss-ping-payload")
            .context("Sunshine session ping missing")?
            .as_bytes()
            .try_into()
            .context("Invalid Sunshine session ping")?;
        Ok(Media { port, ping })
    }
}

pub(crate) async fn negotiate(
    addr: SocketAddr,
    video: u16,
    audio: u16,
    key: &[u8; 16],
    size: (u16, u16),
    hevc: bool,
) -> Result<Streams> {
    let mut rtsp = Rtsp {
        addr,
        seq: 0,
        session: None,
        last_host_seq: None,
        key: LessSafeKey::new(
            aead::UnboundKey::new(&aead::AES_128_GCM, key).expect("AES-128 key length"),
        ),
    };
    let target = format!("rtsp://{addr}");
    rtsp.request("OPTIONS", &target, "", "").await?;
    let desc = rtsp
        .request("DESCRIBE", &target, "Accept: application/sdp\r\n", "")
        .await?;
    let flags = |key: &str| -> Result<u32> {
        desc.body
            .lines()
            .find_map(|l| l.strip_prefix(key))
            .context("Host does not advertise Sunshine encryption features")?
            .trim()
            .parse()
            .context("Invalid encryption features")
    };
    let supported = flags("a=x-ss-general.encryptionSupported:")?;
    let requested = flags("a=x-ss-general.encryptionRequested:")?;
    if supported & 1 == 0 || requested & !supported != 0 || requested & !7 != 0 {
        bail!("Unsupported Sunshine encryption requirements");
    }
    let enabled = supported & 7;
    let audio = rtsp.media("streamid=audio/0/0", audio).await?;
    let video = rtsp.media("streamid=video/0/0", video).await?;
    let (control, reply) = rtsp.setup("streamid=control/13/0", 0).await?;
    let token = reply
        .headers
        .get("x-ss-connect-data")
        .context("Missing Sunshine control token")?
        .parse()?;
    let sdp = format!(
        concat!(
            "v=0\r\n",
            "s=DeskVNC\r\n",
            "t=0 0\r\n",
            "a=x-nv-video[0].clientViewportWd:{}\r\n",
            "a=x-nv-video[0].clientViewportHt:{}\r\n",
            "a=x-nv-video[0].maxFPS:60\r\n",
            "a=x-nv-video[0].packetSize:1024\r\n",
            "a=x-nv-video[0].videoEncoderSlicesPerFrame:1\r\n",
            "a=x-nv-video[0].maxNumReferenceFrames:1\r\n",
            "a=x-nv-vqos[0].bw.maximumBitrateKbps:{}\r\n",
            "a=x-nv-clientSupportHevc:{}\r\n",
            "a=x-nv-video[0].dynamicRangeMode:0\r\n",
            "a=x-nv-vqos[0].bitStreamFormat:{}\r\n",
            "a=x-nv-aqos.packetDuration:5\r\n",
            "a=x-nv-audio.surround.numChannels:2\r\n",
            "a=x-nv-audio.surround.channelMask:3\r\n",
            "a=x-nv-audio.surround.AudioQuality:0\r\n",
            "a=x-nv-general.featureFlags:{}\r\n",
            "a=x-nv-general.useReliableUdp:13\r\n",
            "a=x-ml-general.featureFlags:2\r\n",
            "a=x-ss-general.encryptionEnabled:{}\r\n",
        ),
        size.0,
        size.1,
        if size.1 > 720 { 20000 } else { 10000 },
        u8::from(hevc),
        u8::from(hevc),
        if enabled & 4 != 0 { 0xa7 } else { 0x87 },
        enabled
    );
    rtsp.request(
        "ANNOUNCE",
        "streamid=control/13/0",
        "Content-Type: application/sdp\r\n",
        &sdp,
    )
    .await?;
    rtsp.request("PLAY", "/", "", "").await?;
    Ok(Streams {
        video,
        audio,
        control,
        token,
        encrypt_video: enabled & 2 != 0,
        encrypt_audio: enabled & 4 != 0,
    })
}
