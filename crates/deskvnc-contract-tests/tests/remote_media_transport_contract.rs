use remote_media_transport::{SrtcpReceiver, SrtcpSender, SrtpError, SrtpReceiver};

pub const SSRC: u32 = 0x1122_3344;

pub fn master() -> [u8; 46] {
    // RFC 6188 §7.2 master key and salt. The packet fixtures use independent
    // AES-CTR (Python cryptography) and HMAC-SHA1 (Python hmac). The generator
    // checked all three SRTP session keys against the published KDF values.
    hex::decode(concat!(
        "f0f04914b513f2763a1b1fa130f10e2998f6f6e43e4309d1e622a0e332b9f1b6",
        "3b04803de51ee7c96423ab5b78d2"
    ))
    .unwrap()
    .try_into()
    .unwrap()
}

const BEFORE_WRAP: &str = "b1fbfffe00015f90112233440102030493010001000300010b5573ce57d355652e3cb1163d5fcf364f54330b7ad5bfa7fd";
const LATE: &str = "80fbffff00015f9011223344378189b016c082ff8d09d9e0cfc4963f7361771027a1";
const AFTER_WRAP: &str = "80fb000000015f9011223344cfbc7c9a20eb8cd90707cf21bb578c7bad5390021335";
const FUTURE: &str = "80fb004000015f90112233443dcef7109b5af24236436579d952dff2bb1e4a35ef2d";

#[test]
fn srtp_opens_a_padded_extended_packet_and_tracks_sequence_rollover() {
    let mut receiver = SrtpReceiver::new(&master(), SSRC);
    for (wire, index) in [(BEFORE_WRAP, 65_534), (AFTER_WRAP, 65_536), (LATE, 65_535)] {
        let mut bytes = hex::decode(wire).unwrap();
        let packet = receiver.open(&mut bytes).unwrap();
        assert_eq!(packet.index, index);
        assert_eq!(packet.timestamp, 90_000);
        assert_eq!(packet.payload_type, 123);
        assert!(packet.marker);
        assert_eq!(packet.payload, b"picture data");
    }
    assert_eq!(
        receiver.open(&mut hex::decode(LATE).unwrap()).unwrap_err(),
        SrtpError::Replay
    );

    let mut future = hex::decode(FUTURE).unwrap();
    assert_eq!(receiver.open(&mut future).unwrap().index, 65_600);
    assert_eq!(
        receiver
            .open(&mut hex::decode(AFTER_WRAP).unwrap())
            .unwrap_err(),
        SrtpError::Replay
    );
}

#[test]
fn srtp_rejects_spoofed_headers_and_ciphertext_without_advancing_the_context() {
    let mut receiver = SrtpReceiver::new(&master(), SSRC);
    let original = hex::decode(BEFORE_WRAP).unwrap();
    for (offset, error) in [
        (8, SrtpError::WrongSource),
        (18, SrtpError::Malformed),
        (28, SrtpError::Authentication),
    ] {
        let mut tampered = original.clone();
        tampered[offset] ^= 0x80;
        assert_eq!(receiver.open(&mut tampered).unwrap_err(), error);
    }
    let mut valid = original;
    assert_eq!(receiver.open(&mut valid).unwrap().payload, b"picture data");

    let mut forged_future = hex::decode(FUTURE).unwrap();
    *forged_future.last_mut().unwrap() ^= 1;
    assert_eq!(
        receiver.open(&mut forged_future).unwrap_err(),
        SrtpError::Authentication
    );
    let mut late = hex::decode(LATE).unwrap();
    assert_eq!(receiver.open(&mut late).unwrap().index, 65_535);
}

#[test]
fn srtcp_authenticates_reports_and_protects_picture_loss_feedback() {
    let pli = hex::decode("81ce000211223344aabbccdd").unwrap();
    let protected_pli =
        hex::decode("81ce000211223344ddc99f4280000000ae5fc0536fd23134e9a3").unwrap();
    let rr = hex::decode("80c9000111223344").unwrap();
    let mut protected_rr = hex::decode("80c90001112233440000000144f0aa833e822c4d2cb2").unwrap();

    let mut sender = SrtcpSender::new(&master(), SSRC);
    assert_eq!(sender.seal(&pli[..8]).unwrap_err(), SrtpError::Malformed);
    assert_eq!(sender.seal(&pli).unwrap(), protected_pli);
    let next = sender.seal(&pli).unwrap();
    assert_eq!(&next[12..16], &[0x80, 0, 0, 1]);
    assert_ne!(&next[8..12], &protected_pli[8..12]);

    let mut receiver = SrtcpReceiver::new(&master(), SSRC);
    let mut tampered = protected_pli.clone();
    tampered[12] ^= 0x80;
    assert_eq!(
        receiver.open(&mut tampered).unwrap_err(),
        SrtpError::Authentication
    );
    assert_eq!(receiver.open(&mut protected_rr).unwrap(), rr);
    assert_eq!(receiver.open(&mut protected_pli.clone()).unwrap(), pli);
    assert_eq!(
        receiver.open(&mut protected_pli.clone()).unwrap_err(),
        SrtpError::Replay
    );
}

#[test]
fn srtp_discovers_only_an_authenticated_source() {
    let mut receiver = SrtpReceiver::discover(&master());
    let mut forged = hex::decode(BEFORE_WRAP).unwrap();
    forged[9] ^= 0x80;
    assert_eq!(
        receiver.open(&mut forged).unwrap_err(),
        SrtpError::Authentication
    );
    assert_eq!(receiver.source(), None);
    assert_eq!(
        receiver
            .open(&mut hex::decode(BEFORE_WRAP).unwrap())
            .unwrap()
            .index,
        65534
    );
    assert_eq!(receiver.source(), Some(SSRC));
    assert_eq!(
        receiver.open(&mut forged).unwrap_err(),
        SrtpError::WrongSource
    );
}
