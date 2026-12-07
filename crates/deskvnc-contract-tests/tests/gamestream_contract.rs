use crate::h264_fixture::{blue, red, SIZE};
use remote_core::{ConnectOptions, ProtocolDriver, ProtocolKind, SessionEvent, SessionState};
use remote_video_render::stream::{Picture, StreamDecoder};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

// Two synthetic baseline pictures, red IDR followed by blue P at 720p.
const SPLIT_1080: &[u8] = include_bytes!("fixtures/gamestream-red-left-1080p.264");
const STREAM_720: &[u8] = include_bytes!("fixtures/gamestream-red-blue-720p.264");
fn idr_720() -> &'static [u8] {
    &STREAM_720[..3384]
}

pub(super) fn hevc_pictures() -> Vec<&'static [u8]> {
    // Eight 720p solid red pictures from x265, AUD enabled, no B frames.
    let bytes = include_bytes!("fixtures/gamestream-red-720p.hevc");
    let starts: Vec<_> = bytes
        .windows(6)
        .enumerate()
        .filter_map(|(i, b)| (b == [0, 0, 0, 1, 70, 1]).then_some(i))
        .chain(std::iter::once(bytes.len()))
        .collect();
    assert_eq!(starts.len(), 9);
    starts.windows(2).map(|p| &bytes[p[0]..p[1]]).collect()
}

#[test]
fn hevc_main_checks_geometry_picture_boundaries_and_random_access() {
    use remote_video_decode::hevc::HevcAnnexB;
    let frames = hevc_pictures();
    let size = (1280, 720);
    assert!(HevcAnnexB::parse(frames[0], size).unwrap().independent());
    assert!(!HevcAnnexB::parse(frames[1], size).unwrap().independent());
    assert!(HevcAnnexB::parse(frames[0], (1920, 1080)).is_err());
    assert!(HevcAnnexB::parse(&[frames[0], frames[1]].concat(), size).is_err());
    assert!(HevcAnnexB::parse(idr_720(), size).is_err());
}

async fn server(response: String) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut client, _) = listener.accept().await.unwrap();
        let mut buf = [0; 4096];
        let n = client.read(&mut buf).await.unwrap();
        assert!(std::str::from_utf8(&buf[..n])
            .unwrap()
            .starts_with("GET /serverinfo"));
        let _ = client.write_all(response.as_bytes()).await;
    });
    port
}

#[tokio::test]
async fn probe_reads_sunshine_codec_capabilities_and_custom_https_port() {
    let body = r#"<root status_code="200"><hostname>Game PC</hostname><HttpsPort>55984</HttpsPort><ServerCodecModeSupport>257</ServerCodecModeSupport></root>"#;
    let port = server(format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    ))
    .await;
    let info = gamestream_core::probe_host("127.0.0.1", port)
        .await
        .unwrap();
    assert_eq!(
        (info.name.as_str(), info.codecs, info.https_port),
        ("Game PC", 257, 55984)
    );
}

#[tokio::test]
async fn driver_fails_closed_before_pairing_on_redirect_or_oversized_xml() {
    let driver = gamestream_core::GameStreamDriver::new(std::sync::Arc::new(Memory::default()));
    assert_eq!(driver.kind().as_str(), "gamestream");
    assert_eq!(ProtocolKind::GameStream.default_port(), 47989);
    for response in [
        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1\r\nContent-Length: 0\r\n\r\n"
            .to_string(),
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: 262145\r\n\r\n{}",
            "x".repeat(262145)
        ),
    ] {
        let port = server(response).await;
        let (events, mut rx) = tokio::sync::mpsc::channel(8);
        let _handle = driver
            .spawn(
                "probe".into(),
                ConnectOptions::gamestream("127.0.0.1", port),
                events,
            )
            .unwrap();
        assert!(matches!(
            rx.recv().await,
            Some(SessionEvent::StateChanged(SessionState::Connecting))
        ));
        let Some(SessionEvent::StateChanged(SessionState::Disconnected { reason, .. })) =
            rx.recv().await
        else {
            panic!("Expected failed connection")
        };
        assert!(
            reason.contains("302") || reason.contains("256 KiB"),
            "{reason}"
        );
    }
}

fn check_pixels(pixels: &[u8], size: (u16, u16), red: bool) {
    assert_eq!(pixels.len(), usize::from(size.0) * usize::from(size.1) * 4);
    let channel = if red { 0 } else { 2 };
    assert!(pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| p[channel] > 180 && p[2 - channel] < 60 && p[3] == 255));
}

#[test]
fn software_stream_decoder_waits_for_idr_and_preserves_delta_order() {
    let mut decoder = StreamDecoder::new(false);
    assert!(decoder.decode(blue(), SIZE).unwrap().is_none());
    for (unit, is_red) in [(red(), true), (blue(), false)] {
        let frame = decoder.decode(unit, SIZE).unwrap().unwrap();
        match frame {
            Picture::Rgba(pixels) => check_pixels(&pixels, SIZE, is_red),
            #[cfg(target_os = "macos")]
            _ => panic!("software selection ignored"),
        }
    }
    assert!(decoder.decode(red(), (640, 480)).is_err());
}

#[test]
fn superseded_stream_pictures_preserve_the_moving_window_through_a_burst() {
    use crate::h264_fixture::{assert_window_position, moving_window, MOVING_SIZE};
    use remote_video_render::stream::StreamFrame;

    let mut decoder = StreamDecoder::new(false);
    let frames = moving_window();
    for (index, data) in frames.iter().enumerate() {
        let present = index == 0 || index + 1 == frames.len();
        match decoder.decode_frame(data, MOVING_SIZE, present).unwrap() {
            StreamFrame::Picture(Picture::Rgba(pixels)) if present => {
                assert_window_position(&pixels, index);
            }
            StreamFrame::Reference if !present => {}
            _ => panic!("unexpected decoder output for frame {index}"),
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires an accessible macOS hardware H.264 decoder"]
fn videotoolbox_presents_retained_metal_surfaces_for_idr_and_delta() {
    let mut decoder = StreamDecoder::new(true);
    let Some(Picture::Surface(first)) = decoder.decode(idr_720(), (1280, 720)).unwrap() else {
        panic!("VideoToolbox unavailable")
    };
    let Some(Picture::Surface(second)) = decoder.decode(&STREAM_720[3384..], (1280, 720)).unwrap()
    else {
        panic!("Expected hardware delta frame")
    };
    check_pixels(&second.rgba().unwrap(), (1280, 720), false);
    check_pixels(&first.rgba().unwrap(), (1280, 720), true);
    let Some(Picture::Surface(full_hd)) = decoder.decode(SPLIT_1080, (1920, 1080)).unwrap() else {
        panic!("Expected a 1080p hardware surface")
    };
    let pixels = full_hd.rgba().unwrap();
    let pixel = |x: usize| &pixels[(540 * 1920 + x) * 4..][..4];
    assert!(pixel(480)[0] > 200 && pixel(480)[2] < 30);
    assert!(pixel(1440)[2] > 200 && pixel(1440)[0] < 30);
}

#[derive(Default)]
struct Memory(std::sync::Mutex<Option<zeroize::Zeroizing<String>>>);
impl gamestream_core::PairingStore for Memory {
    fn load(&self, _: &str) -> anyhow::Result<Option<zeroize::Zeroizing<String>>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, _: &str, identity: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            identity.encode_utf16().count() * 2 <= 2560,
            "GameStream identity exceeds the Windows Credential Manager limit"
        );
        *self.0.lock().unwrap() = Some(zeroize::Zeroizing::new(identity.to_owned()));
        Ok(())
    }
}

mod peer {
    use super::*;
    use remote_core::{events::ProtocolEvent, ClientCommand, RectPayload};
    use ring::{aead, rand::SystemRandom, signature};
    use starfire_core::{
        hex,
        pairing::{
            crypto::{aes_ecb_decrypt, aes_ecb_encrypt, pin_key, sha256},
            identity::cert_signature_of,
        },
    };
    use std::{collections::BTreeMap, sync::Arc, time::Duration};
    use tokio::{
        io::{AsyncRead, AsyncWrite},
        net::UdpSocket,
        sync::oneshot,
    };

    async fn request(
        socket: &mut (impl AsyncRead + Unpin),
    ) -> (String, BTreeMap<String, String>, Vec<u8>) {
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            assert!(header.len() < 16384);
            header.push(socket.read_u8().await.unwrap());
        }
        let text = std::str::from_utf8(&header).unwrap();
        let mut lines = text.lines();
        let first = lines.next().unwrap().to_owned();
        let fields: BTreeMap<_, _> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.to_lowercase(), v.trim().to_owned()))
            .collect();
        let n = fields
            .get("content-length")
            .map(|s| s.parse::<usize>().unwrap())
            .unwrap_or(0);
        let mut data = vec![0; n];
        socket.read_exact(&mut data).await.unwrap();
        (first, fields, data)
    }
    async fn xml(socket: &mut (impl AsyncWrite + Unpin), fields: &str, close: bool) {
        let body = format!("<root status_code=\"200\">{fields}</root>");
        let connection = if close { "Connection: close\r\n" } else { "" };
        socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\n{connection}Content-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        if close {
            socket.shutdown().await.unwrap();
        }
    }
    fn target(line: &str) -> reqwest::Url {
        reqwest::Url::parse(&format!(
            "http://localhost{}",
            line.split_whitespace().nth(1).unwrap()
        ))
        .unwrap()
    }
    fn param(url: &reqwest::Url, name: &str) -> String {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .unwrap()
            .1
            .into_owned()
    }
    async fn listener() -> TcpListener {
        TcpListener::bind("127.0.0.1:0").await.unwrap()
    }

    #[derive(Copy, Clone, PartialEq, Eq)]
    enum VideoCase {
        H264Host,
        H264Client,
        Hevc,
        RejectHevc,
    }

    struct Host {
        http: TcpListener,
        https: TcpListener,
        rtsp: TcpListener,
        cert: rcgen::CertifiedKey,
        pin: Option<oneshot::Receiver<String>>,
        paired_client: Option<Vec<u8>>,
    }
    impl Host {
        async fn run(&mut self, wrong_proof: bool, active: u32, case: VideoCase) {
            let mut pin = self.pin.take();
            let mut pin_key_bytes = [0; 16];
            let prepaired = self.paired_client.is_some();
            let mut client_cert = self.paired_client.clone().unwrap_or_default();
            let server_secret = [0x35; 16];
            let server_challenge = [0x61; 16];
            let mut discovery_socket = None;
            for stage in 0..if prepaired { 1 } else { 5 } {
                let (mut sock, _) = self.http.accept().await.unwrap();
                let (line, _, _) = request(&mut sock).await;
                let url = target(&line);
                let body = match stage {
                    0 => format!(
                        "<hostname>Test host</hostname><ServerCodecModeSupport>{}</ServerCodecModeSupport><HttpsPort>{}</HttpsPort><currentgame>{active}</currentgame>",
                        if case == VideoCase::H264Host {1} else {257},
                        self.https.local_addr().unwrap().port()
                    ),
                    1 => {
                        assert_eq!(param(&url,"phrase"),"getservercert");
                        let digits=pin.take().unwrap().await.unwrap();
                        assert!(digits.len()==4 && digits.bytes().all(|c|c.is_ascii_digit()));
                        pin_key_bytes=pin_key(&hex::decode(&param(&url,"salt")).unwrap(),&digits);
                        client_cert=hex::decode(&param(&url,"clientcert")).unwrap();
                        format!("<paired>1</paired><plaincert>{}</plaincert>",hex::encode(self.cert.cert.pem().as_bytes()))
                    }
                    2 => {
                        let challenge=aes_ecb_decrypt(&pin_key_bytes,&hex::decode(&param(&url,"clientchallenge")).unwrap());
                        let mut proof=sha256(&[&challenge,&cert_signature_of(self.cert.cert.der()).unwrap(),&server_secret]).to_vec();
                        if wrong_proof {proof[0]^=1;}
                        proof.extend_from_slice(&server_challenge);
                        format!("<paired>1</paired><challengeresponse>{}</challengeresponse>",hex::encode(&aes_ecb_encrypt(&pin_key_bytes,&proof)))
                    }
                    3 => {
                        assert_eq!(hex::decode(&param(&url,"serverchallengeresp")).unwrap().len(),32);
                        let rng=SystemRandom::new();
                        let sign=signature::EcdsaKeyPair::from_pkcs8(&signature::ECDSA_P256_SHA256_ASN1_SIGNING,&self.cert.key_pair.serialize_der(),&rng).unwrap();
                        let mut signed=server_secret.to_vec();
                        signed.extend_from_slice(sign.sign(&rng,&server_secret).unwrap().as_ref());
                        format!("<paired>1</paired><pairingsecret>{}</pairingsecret>",hex::encode(&signed))
                    }
                    _=>{assert!(hex::decode(&param(&url,"clientpairingsecret")).unwrap().len()>16);"<paired>1</paired>".into()}
                };
                let keep_discovery = stage == 0 && !prepaired;
                xml(&mut sock, &body, !keep_discovery).await;
                if keep_discovery {
                    // The client must use a new connection before it can
                    // observe Sunshine closing the discovery socket.
                    discovery_socket = Some(sock);
                }
                if wrong_proof && stage == 3 {
                    return;
                }
            }
            drop(discovery_socket);
            self.paired_client = Some(client_cert.clone());
            use rustls_pki_types::{pem::PemObject, CertificateDer, PrivatePkcs8KeyDer};
            let mut trusted = rustls::RootCertStore::empty();
            trusted
                .add(CertificateDer::from_pem_slice(&client_cert).unwrap())
                .unwrap();
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let verify = rustls::server::WebPkiClientVerifier::builder_with_provider(
                Arc::new(trusted),
                provider.clone(),
            )
            .build()
            .unwrap();
            let tls = rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_client_cert_verifier(verify)
                .with_single_cert(
                    vec![self.cert.cert.der().clone()],
                    PrivatePkcs8KeyDer::from(self.cert.key_pair.serialize_der()).into(),
                )
                .unwrap();
            let tls = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
            let mut session_key = Vec::new();
            let mut key_id = 0u32;
            let action = if active == 0 { "/launch" } else { "/resume" };
            let paths = ["/pair", "/serverinfo", "/applist", action];
            for &path in &paths[usize::from(prepaired)..] {
                let (stream, _) = self.https.accept().await.unwrap();
                let mut sock = tls.accept(stream).await.unwrap();
                let url = target(&request(&mut sock).await.0);
                assert_eq!(url.path(), path);
                let fields = match path {
                    "/pair" => "<paired>1</paired>".into(),
                    "/serverinfo" => {
                        format!("<PairStatus>1</PairStatus><currentgame>{active}</currentgame>")
                    }
                    "/applist" => "<App><AppTitle>Desktop</AppTitle><ID>123</ID></App>".into(),
                    _ => {
                        assert_eq!(param(&url, "corever"), "1");
                        assert_eq!(
                            param(&url, "mode"),
                            if active == 123 {
                                "1920x1080x60"
                            } else {
                                "1280x720x60"
                            }
                        );
                        assert_eq!(param(&url, "localAudioPlayMode"), "0");
                        key_id = param(&url, "rikeyid").parse::<i32>().unwrap() as u32;
                        session_key = hex::decode(&param(&url, "rikey")).unwrap();
                        format!(
                            "<gamesession>1</gamesession><sessionUrl0>rtspenc://{}</sessionUrl0>",
                            self.rtsp.local_addr().unwrap()
                        )
                    }
                };
                xml(&mut sock, &fields, true).await;
                if path == "/applist" && active == 99 {
                    return;
                }
            }
            media_peer(&self.rtsp, &session_key, key_id, active == 123, case).await;
        }
    }

    async fn media_peer(
        rtsp: &TcpListener,
        key: &[u8],
        key_id: u32,
        full_hd: bool,
        case: VideoCase,
    ) {
        let hevc = matches!(case, VideoCase::Hevc | VideoCase::RejectHevc);
        let video = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let audio = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let control = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        control.set_nonblocking(true).unwrap();
        let control_port = control.local_addr().unwrap().port();
        for method in [
            "OPTIONS", "DESCRIBE", "SETUP", "SETUP", "SETUP", "ANNOUNCE", "PLAY",
        ] {
            let (mut sock, _) = rtsp.accept().await.unwrap();
            let mut prefix = [0; 24];
            sock.read_exact(&mut prefix).await.unwrap();
            let size = u32::from_be_bytes(prefix[..4].try_into().unwrap());
            assert!(size & 0x80000000 != 0 && size & 0x7fffffff < 4096);
            let mut encrypted = vec![0; (size & 0x7fffffff) as usize];
            sock.read_exact(&mut encrypted).await.unwrap();
            let seqno = u32::from_be_bytes(prefix[4..8].try_into().unwrap());
            let mut iv = [0; 12];
            iv[..4].copy_from_slice(&seqno.to_le_bytes());
            iv[10..].copy_from_slice(b"CR");
            let cipher =
                aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, key).unwrap());
            let tag = aead::Tag::from(<[u8; 16]>::try_from(&prefix[8..]).unwrap());
            let mut plaintext = &*cipher
                .open_in_place_separate_tag(
                    aead::Nonce::assume_unique_for_key(iv),
                    aead::Aad::empty(),
                    tag,
                    &mut encrypted,
                    0..,
                )
                .unwrap();
            let (line, headers, body) = request(&mut plaintext).await;
            assert_eq!(line.split_whitespace().next(), Some(method));
            let seq = &headers["cseq"];
            let mut extra = String::new();
            let mut reply = "";
            if method == "SETUP" {
                let (port, tag) = if line.contains("audio") {
                    (
                        audio.local_addr().unwrap().port(),
                        "X-SS-Ping-Payload: abcdefghijklmnop",
                    )
                } else if line.contains("video") {
                    (
                        video.local_addr().unwrap().port(),
                        "X-SS-Ping-Payload: ABCDEFGHIJKLMNOP",
                    )
                } else {
                    (control_port, "X-SS-Connect-Data: 42")
                };
                extra = format!("Session: test1\r\nTransport: server_port={port}\r\n{tag}\r\n");
            } else if method == "DESCRIBE" {
                reply = if full_hd {
                    "a=x-ss-general.encryptionSupported:3\r\na=x-ss-general.encryptionRequested:3\r\n"
                } else {
                    "a=x-ss-general.encryptionSupported:7\r\na=x-ss-general.encryptionRequested:7\r\n"
                };
            } else if method == "ANNOUNCE" {
                let sdp = std::str::from_utf8(&body).unwrap();
                assert!(sdp.contains(&format!(
                    "x-nv-vqos[0].bitStreamFormat:{}\r\n",
                    u8::from(hevc)
                )));
                assert!(sdp.contains(&format!("x-nv-clientSupportHevc:{}\r\n", u8::from(hevc))));
                assert!(sdp.contains(if full_hd {
                    "x-ss-general.encryptionEnabled:3\r\n"
                } else {
                    "x-ss-general.encryptionEnabled:7\r\n"
                }));
                assert!(sdp.contains(if full_hd {
                    "clientViewportHt:1080\r\n"
                } else {
                    "clientViewportHt:720\r\n"
                }));
            }
            let reject = method == "ANNOUNCE" && case == VideoCase::RejectHevc;
            let status = if reject {
                "415 Unsupported Media Type"
            } else {
                "200 OK"
            };
            let mut response = format!(
                "RTSP/1.0 {status}\r\nCSeq: {seq}\r\n{extra}Content-Length: {}\r\n\r\n{reply}",
                reply.len()
            )
            .into_bytes();
            iv[10] = b'H';
            let tag = cipher
                .seal_in_place_separate_tag(
                    aead::Nonce::assume_unique_for_key(iv),
                    aead::Aad::empty(),
                    &mut response,
                )
                .unwrap();
            let len = (0x80000000 | response.len() as u32).to_be_bytes();
            sock.write_all(&[&len[..], &seqno.to_be_bytes(), tag.as_ref(), &response].concat())
                .await
                .unwrap();
            if reject {
                return;
            }
        }
        let control_key = key.to_vec();
        let connected = tokio::task::spawn_blocking(move || {
            let mut host = rusty_enet::Host::new(
                control,
                rusty_enet::HostSettings {
                    peer_limit: 1,
                    ..Default::default()
                },
            )
            .unwrap();
            let start = std::time::Instant::now();
            let cipher = aead::LessSafeKey::new(
                aead::UnboundKey::new(&aead::AES_128_GCM, &control_key).unwrap(),
            );
            let mut received = Vec::new();
            let mut idr = false;
            while start.elapsed() < Duration::from_secs(5) {
                if let Some(rusty_enet::Event::Receive { packet, .. }) = host.service().unwrap() {
                    let mut raw = packet.data().to_vec();
                    assert_eq!(&raw[..2], &1u16.to_le_bytes());
                    let mut iv = [0; 12];
                    iv[..4].copy_from_slice(&raw[4..8]);
                    iv[10..].copy_from_slice(b"CC");
                    let tag = aead::Tag::from(<[u8; 16]>::try_from(&raw[8..24]).unwrap());
                    let data = cipher
                        .open_in_place_separate_tag(
                            aead::Nonce::assume_unique_for_key(iv),
                            aead::Aad::empty(),
                            tag,
                            &mut raw[24..],
                            0..,
                        )
                        .unwrap();
                    let kind = u16::from_le_bytes(data[..2].try_into().unwrap());
                    if kind == 0x0302 {
                        idr = true;
                    }
                    if kind != 0x0206 {
                        continue;
                    }
                    assert!(idr);
                    let body = &data[4..];
                    assert_eq!(
                        u16::from_le_bytes(data[2..4].try_into().unwrap()) as usize,
                        body.len()
                    );
                    assert_eq!(
                        u32::from_be_bytes(body[..4].try_into().unwrap()) as usize,
                        body.len() - 4
                    );
                    let magic = u32::from_le_bytes(body[4..8].try_into().unwrap());
                    let value = match magic {
                        5 => {
                            let (w, h): (u16, u16) =
                                if full_hd { (1919, 1079) } else { (1279, 719) };
                            assert_eq!(
                                &body[8..],
                                &[
                                    &99u16.to_be_bytes()[..],
                                    &50u16.to_be_bytes(),
                                    &[0, 0],
                                    &w.to_be_bytes(),
                                    &h.to_be_bytes()
                                ]
                                .concat()
                            );
                            0
                        }
                        3 | 4 => u16::from_le_bytes(body[9..11].try_into().unwrap()),
                        8 | 9 => u16::from(body[8]),
                        0x17 => {
                            assert_eq!(&body[8..], "я".as_bytes());
                            0
                        }
                        10 => u16::from_be_bytes(body[8..10].try_into().unwrap()),
                        _ => panic!("unexpected input kind {magic}"),
                    };
                    received.push((magic, value));
                    if received.len() == 9 {
                        assert_eq!(
                            received,
                            [
                                (5, 0),
                                (8, 1),
                                (3, 0x41),
                                (10, 120),
                                (4, 0x41),
                                (9, 1),
                                (3, 0x42),
                                (4, 0x42),
                                (0x17, 0)
                            ]
                        );
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            panic!("Missing input messages: {received:?}");
        });
        let mut buf = [0; 32];
        let (n, dest) = video.recv_from(&mut buf).await.unwrap();
        assert_eq!((n, &buf[..16]), (20, b"ABCDEFGHIJKLMNOP".as_slice()));
        let (_, audio_dest) = audio.recv_from(&mut buf).await.unwrap();
        let tone = include_bytes!("fixtures/gamestream-tone-5ms.opus-packet");
        // Exercise sequence wrap, one reordered pair, and a duplicate. Send
        // them back to back so timer granularity cannot turn reordering into loss.
        for (sequence, timestamp) in [(65535u16, 0u32), (1, 10), (0, 5), (0, 5), (3, 20)] {
            let mut packet = vec![0x80, 97];
            packet.extend_from_slice(&sequence.to_be_bytes());
            packet.extend_from_slice(&timestamp.to_be_bytes());
            packet.extend_from_slice(&[0; 4]);
            if full_hd {
                packet.extend_from_slice(tone);
            } else {
                use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
                let mut iv = [0; 16];
                iv[..4].copy_from_slice(&key_id.wrapping_add(sequence.into()).to_be_bytes());
                let mut padded = [0; 128];
                padded[..tone.len()].copy_from_slice(tone);
                let cipher = cbc::Encryptor::<aes::Aes128>::new_from_slices(key, &iv).unwrap();
                packet.extend_from_slice(
                    cipher
                        .encrypt_padded_mut::<Pkcs7>(&mut padded, tone.len())
                        .unwrap(),
                );
            }
            audio.send_to(&packet, audio_dest).await.unwrap();
        }
        audio.send_to(&[0x80, 97], audio_dest).await.unwrap();
        let hevc_frames = hevc_pictures();
        let frames: &[&[u8]] = if hevc {
            &hevc_frames[..2]
        } else if full_hd {
            &[SPLIT_1080]
        } else {
            &[idr_720(), &STREAM_720[3384..]]
        };
        let mut sequence = 0u16;
        for (index, frame) in frames.iter().enumerate() {
            let number = index as u32 + 1;
            let mut payload = vec![0, 0, 0, if index == 0 { 2 } else { 1 }, 0, 0, 0, 0];
            payload.extend_from_slice(frame);
            let k = payload.len().div_ceil(1024);
            let last = payload.len() - (k - 1) * 1024;
            payload[4..6].copy_from_slice(&(last as u16).to_le_bytes());
            payload.resize(k * 1024, 0);
            let cipher =
                aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, key).unwrap());
            for i in (0..k).rev() {
                let mut pkt = vec![0; 32];
                pkt[0] = 0x90;
                let packet_sequence = sequence + i as u16;
                pkt[2..4].copy_from_slice(&packet_sequence.to_be_bytes());
                pkt[16..20].copy_from_slice(&(u32::from(packet_sequence) << 8).to_le_bytes());
                pkt[20..24].copy_from_slice(&number.to_le_bytes());
                pkt[24] = 1 | if i == 0 { 4 } else { 0 } | if i + 1 == k { 2 } else { 0 };
                pkt[26] = 0x10;
                pkt[28..32]
                    .copy_from_slice(&(((k as u32) << 22) | ((i as u32) << 12)).to_le_bytes());
                pkt.extend_from_slice(&payload[i * 1024..(i + 1) * 1024]);
                let mut iv = [0u8; 12];
                iv[..2].copy_from_slice(&packet_sequence.to_le_bytes());
                iv[11] = b'V';
                let tag = cipher
                    .seal_in_place_separate_tag(
                        aead::Nonce::assume_unique_for_key(iv),
                        aead::Aad::empty(),
                        &mut pkt,
                    )
                    .unwrap();
                let packet = [iv.as_slice(), &number.to_le_bytes(), tag.as_ref(), &pkt].concat();
                video.send_to(&packet, dest).await.unwrap();
            }
            sequence += k as u16;
        }
        connected.await.unwrap();
    }

    fn check_audio(packet: &remote_core::events::AudioPacket) {
        assert_eq!(
            (packet.sample_rate, packet.channels, packet.pcm.len()),
            (48000, 2, 480)
        );
        // Reference PCM from libopus for successive copies of the 5 ms tone.
        let reference = match packet.timestamp_ms {
            0 => [113, -1128, -114, -1791],
            5 => [1092, -3093, 1685, -3376],
            10 => [1299, -4918, 3164, -4814],
            _ => return,
        };
        for (index, expected) in [120, 193, 288, 431].into_iter().zip(reference) {
            assert!(
                packet.pcm[index].abs_diff(expected) <= 3,
                "PCM reference at {index}: {} vs {expected}",
                packet.pcm[index]
            );
        }
    }

    async fn connect(wrong_proof: bool, active: u32, case: VideoCase) {
        let (pin_tx, pin) = oneshot::channel();
        let mut pin_tx = Some(pin_tx);
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        let store = Arc::new(Memory::default());
        let paired_client = if active == 99 {
            // Exercise a credential written by the previous viewer. The host
            // accepts only this client certificate and never offers a PIN.
            let identity = starfire_core::pairing::ClientIdentity::generate("DeskVNC").unwrap();
            let legacy = serde_json::json!({
                "uid": identity.unique_id,
                "cert": identity.cert_pem,
                "key": identity.key_pem,
                "host_cert": cert.cert.der().as_ref(),
            });
            *store.0.lock().unwrap() = Some(zeroize::Zeroizing::new(legacy.to_string()));
            Some(identity.cert_pem.into_bytes())
        } else {
            None
        };
        let mut host = Host {
            http: listener().await,
            https: listener().await,
            rtsp: listener().await,
            cert,
            pin: Some(pin),
            paired_client,
        };
        let port = host.http.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            host.run(wrong_proof, active, case).await;
            if case == VideoCase::RejectHevc {
                host.run(false, active, VideoCase::H264Client).await;
            }
        });
        let driver = gamestream_core::GameStreamDriver::new(store.clone());
        let (events, mut rx) = tokio::sync::mpsc::channel(16);
        // Model a short backlog without depending on the test executor's timing.
        let _backlog = if active == 0 && !wrong_proof {
            Some(events.reserve_many(4).await.unwrap())
        } else {
            None
        };
        let mut options = ConnectOptions::gamestream("127.0.0.1", port);
        options.view_only = true;
        options.gamestream_hevc = case != VideoCase::H264Client;
        let (audio_tx, audio_rx) = std::sync::mpsc::sync_channel(16);
        let mut audio_rx = Some(audio_rx);
        if active == 123 {
            options.gamestream_audio_output = Some(audio_tx);
            options.protocol = remote_core::options::ProtocolOptions::GameStream(
                remote_core::options::GameStreamResolution::FullHd,
            );
        }
        let handle = driver
            .spawn("stream".into(), options, events.clone())
            .unwrap();
        let mut timestamps = Vec::new();
        let mut frames = 0;
        let mut decoder = StreamDecoder::new(false);
        loop {
            match rx.recv().await.unwrap() {
                SessionEvent::Protocol(ProtocolEvent::GameStreamPairingPin(pin)) => {
                    assert_ne!(active, 99, "a saved identity should not request a new PIN");
                    assert!(!format!("{pin:?}").contains(&pin.0));
                    pin_tx.take().unwrap().send(pin.0).unwrap();
                }
                SessionEvent::StateChanged(SessionState::Negotiating) if active == 123 => {
                    // Hold every video/event slot until five audio packets have
                    // reached the renderer through its own route.
                    while events.try_send(SessionEvent::Bell).is_ok() {}
                    let receiver = audio_rx.take().unwrap();
                    let packets = tokio::task::spawn_blocking(move || {
                        (0..5)
                            .map(|_| receiver.recv_timeout(Duration::from_secs(3)).unwrap())
                            .collect::<Vec<_>>()
                    })
                    .await
                    .unwrap();
                    for packet in packets {
                        check_audio(&packet);
                        timestamps.push(packet.timestamp_ms);
                    }
                }
                SessionEvent::Audio(packet) => {
                    assert_ne!(active, 123, "sideband audio leaked into video queue");
                    check_audio(&packet);
                    timestamps.push(packet.timestamp_ms);
                }
                SessionEvent::Protocol(ProtocolEvent::GameStreamHevc { size, data }) => {
                    assert!(case == VideoCase::Hevc);
                    assert_eq!(size, (1280, 720));
                    assert_eq!(data, hevc_pictures()[frames]);
                    frames += 1;
                }
                SessionEvent::FramebufferUpdate { mut rects, .. } => {
                    assert!(case != VideoCase::Hevc);
                    assert!(!wrong_proof);
                    let frame = rects.remove(0);
                    let RectPayload::H264 { data, .. } = frame.payload else {
                        panic!("Expected coded H.264")
                    };
                    let size = (frame.rect.width, frame.rect.height);
                    let Some(Picture::Rgba(pixels)) = decoder.decode(&data, size).unwrap() else {
                        panic!("Expected decoded picture")
                    };
                    assert_eq!(
                        size,
                        if active == 123 {
                            (1920, 1080)
                        } else {
                            (1280, 720)
                        }
                    );
                    let blue = frames == 1;
                    assert!(if blue {
                        pixels[2] > 200 && pixels[0] < 30
                    } else {
                        pixels[0] > 200 && pixels[2] < 30
                    });
                    let last = &pixels[pixels.len() - 4..];
                    assert!(if active == 123 || blue {
                        last[2] > 200 && last[0] < 30
                    } else {
                        last[0] > 200 && last[2] < 30
                    });
                    frames += 1;
                }
                SessionEvent::Stats(stats) if frames == (if active == 123 { 1 } else { 2 }) => {
                    assert_eq!(timestamps, [0, 5, 10, 15, 20]);
                    let audio = stats.gamestream_audio.unwrap();
                    assert_eq!((audio.data_packets, audio.decoded_packets), (5, 4));
                    assert_eq!(
                        (
                            audio.missing_packets,
                            audio.concealed_packets,
                            audio.invalid_packets,
                            audio.delivery_drops
                        ),
                        (1, 1, 1, 0)
                    );
                    assert!(audio.payload_kbps > 0.);
                    let key = |k| ClientCommand::Key {
                        keysym: k,
                        keycode: None,
                        down: true,
                    };
                    let pointer = |button_mask| ClientCommand::Pointer {
                        x: 99,
                        y: 50,
                        button_mask,
                    };
                    handle
                        .try_send_ordered([
                            key(120),
                            ClientCommand::SetViewOnly(false),
                            pointer(1),
                            key(97),
                            pointer(9),
                            ClientCommand::SetViewOnly(true),
                            key(120),
                            ClientCommand::SetViewOnly(false),
                            key(98),
                            ClientCommand::ReleaseAllKeys,
                            key(0x0100_044f),
                        ])
                        .unwrap();
                    break;
                }
                SessionEvent::StateChanged(SessionState::Disconnected { reason, .. }) => {
                    assert!(
                        wrong_proof && reason.contains("PIN did not match")
                            || active == 99 && reason.contains("other than Desktop"),
                        "{reason}"
                    );
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(store.0.lock().unwrap().is_some(), !wrong_proof);
        server.await.unwrap();
        handle.shutdown();
    }

    #[tokio::test]
    async fn paired_stream_authenticates_control_and_reorders_encrypted_video_before_decode() {
        tokio::time::timeout(
            Duration::from_secs(15),
            connect(false, 0, VideoCase::H264Client),
        )
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn hevc_main_is_negotiated_and_delivered_in_order_when_both_peers_support_it() {
        tokio::time::timeout(Duration::from_secs(15), connect(false, 0, VideoCase::Hevc))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn rejected_hevc_retries_with_avc_using_the_same_pairing() {
        tokio::time::timeout(
            Duration::from_secs(15),
            connect(false, 0, VideoCase::RejectHevc),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn running_desktop_is_resumed_and_a_different_app_is_left_running() {
        for active in [123, 99] {
            tokio::time::timeout(
                Duration::from_secs(15),
                connect(false, active, VideoCase::H264Host),
            )
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn incorrect_server_proof_is_rejected_before_client_secret_or_persistence() {
        tokio::time::timeout(
            Duration::from_secs(10),
            connect(true, 0, VideoCase::H264Host),
        )
        .await
        .unwrap();
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "times hardware decode on a real Mac"]
fn measure_h264_720p_decode_to_surface_and_cpu_rgba() {
    // Compressed input and negotiated geometry are identical. Stop the timer
    // at a presentable frame, before GPUI paint, display sync or readback.
    let bytes = idr_720();
    for hardware in [true, false] {
        let mut decoder = StreamDecoder::new(hardware);
        let mut samples = Vec::new();
        for i in 0..110 {
            let start = std::time::Instant::now();
            let picture = decoder.decode(bytes, (1280, 720)).unwrap().unwrap();
            let us = start.elapsed().as_micros();
            assert_eq!(matches!(picture, Picture::Surface(_)), hardware);
            if i >= 10 {
                samples.push(us);
            }
        }
        samples.sort_unstable();
        eprintln!(
            "{} 720p H.264 IDR, 100 samples after warm-up: p50 {} us, p95 {} us",
            if hardware {
                "VideoToolbox surface"
            } else {
                "OpenH264 RGBA"
            },
            samples[49],
            samples[94]
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_pairing_is_protected_and_bound_to_its_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pairing.dpapi");
    let account = b"deskvnc-gamestream:http://example.test:47989";
    let identity = "private-key-material".repeat(150);
    assert!(windows_protected_store::load(&path, account)
        .unwrap()
        .is_none());
    windows_protected_store::save(&path, account, identity.as_bytes()).unwrap();
    assert!(!std::fs::read(&path)
        .unwrap()
        .windows(20)
        .any(|s| s == b"private-key-material"));
    assert_eq!(
        windows_protected_store::load(&path, account)
            .unwrap()
            .unwrap()
            .as_slice(),
        identity.as_bytes()
    );
    assert!(windows_protected_store::load(&path, b"other endpoint").is_err());
}
