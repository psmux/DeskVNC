use remote_audio::{EldDecoder, Player};
use remote_media_transport::RtpPacket;
use std::time::{Duration, Instant};
use vnc_core::apple::media::AppleAudioStream;

// afconvert AAC-ELD (480 frames). The independently generated 48 kHz PCM
// source carries 1 kHz on the left and 2 kHz on the right, at low amplitude.
fn tone() -> Vec<&'static [u8]> {
    let mut bytes = include_bytes!("fixtures/apple-eld-stereo.bin").as_slice();
    let mut units = Vec::new();
    while !bytes.is_empty() {
        let len = u16::from_be_bytes(bytes[..2].try_into().unwrap()) as usize;
        units.push(&bytes[2..2 + len]);
        bytes = &bytes[2 + len..];
    }
    units
}
fn packet(index: u64, timestamp: u32, payload: &[u8]) -> RtpPacket<'_> {
    RtpPacket {
        index,
        timestamp,
        payload_type: 101,
        marker: false,
        payload,
    }
}

#[test]
fn eld_stereo_preserves_frequency_channels_and_sample_count() {
    let mut decoder = EldDecoder::new().unwrap();
    let mut samples = Vec::new();
    for unit in tone() {
        let pcm = decoder.decode(unit).unwrap();
        assert_eq!(pcm.len(), 960);
        samples.extend(pcm);
    }
    let energy = |channel: usize, f: f64| {
        let mut re = 0.0;
        let mut im = 0.0;
        for (i, p) in samples[1920..].as_chunks::<2>().0.iter().enumerate() {
            let angle = std::f64::consts::TAU * f * i as f64 / 48000.;
            re += f64::from(p[channel]) * angle.cos();
            im += f64::from(p[channel]) * angle.sin();
        }
        re * re + im * im
    };
    for (channel, want, other) in [(0, 1000., 2000.), (1, 2000., 1000.)] {
        assert!(energy(channel, want) > 1e8);
        assert!(energy(channel, want) > 100. * energy(channel, other));
    }
    assert!(decoder.decode(&[]).is_err());
    assert!(decoder.decode(&vec![0; 8193]).is_err());
}

#[test]
fn eld_reorders_and_skips_loss_across_timestamp_rollover() {
    let units = tone();
    let mut stream = AppleAudioStream::default();
    let now = Instant::now();
    let base = u32::MAX - 100;
    let mut times = Vec::new();
    for n in [0, 2, 1, 1, 4] {
        stream.push(
            packet(
                65535 + n as u64,
                base.wrapping_add(n as u32 * 480),
                units[n],
            ),
            now,
        );
        while let Some(p) = stream.pop(now) {
            assert_eq!((p.channels, p.sample_rate, p.pcm.len()), (2, 48000, 960));
            times.push(p.timestamp_ms);
        }
    }
    assert_eq!(times, [0, 10, 20]);
    assert!(stream.pop(now + Duration::from_millis(24)).is_none());
    assert_eq!(
        stream
            .pop(now + Duration::from_millis(26))
            .unwrap()
            .timestamp_ms,
        40
    );
    stream.push(packet(65538, base.wrapping_add(3 * 480), units[3]), now);
    assert!(stream.pop(now + Duration::from_secs(1)).is_none());
}

#[test]
fn eld_rejects_an_unoffered_payload_type_and_oversized_units() {
    let now = Instant::now();
    let units = tone();
    let mut stream = AppleAudioStream::default();
    let mut wrong = packet(1, 0, units[0]);
    wrong.payload_type = 100;
    stream.push(wrong, now);
    stream.push(packet(1, 0, &[]), now);
    stream.push(packet(1, 0, &[0; 8193]), now);
    assert!(stream.pop(now + Duration::from_secs(1)).is_none());
    stream.push(packet(1, 0, units[0]), now);
    assert_eq!(stream.pop(now).unwrap().timestamp_ms, 0);
}

#[test]
#[ignore = "uses the Mac's default output device and plays a brief low-level stereo tone"]
fn mac_output_returns_buffers_during_real_time_playback() {
    use remote_core::AudioOutput;
    let device = remote_audio::MacAudioOutput::default();
    let mut playback = device.open_stream();
    let mut stream = AppleAudioStream::default();
    let units = tone();
    for i in 0..55 {
        let now = Instant::now();
        stream.push(
            packet(i as u64, i as u32 * 480, units[i % units.len()]),
            now,
        );
        let unit = stream.pop(now).unwrap();
        playback(unit);
        std::thread::sleep(Duration::from_millis(10));
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while device.stats().returned < 12 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let stats = device.stats();
    assert_eq!(stats.device_error, 0, "{stats:?}");
    assert!(stats.returned >= 12, "{stats:?}");
}

#[test]
#[ignore = "uses the Mac's default output device in real time"]
fn mac_output_recovers_after_a_startup_burst() {
    let player = Player::start().unwrap();
    // Saturate the short playout queue, then deliver ten 10 ms units together
    // every 100 ms as observed on the live audio leg.
    let mut time = 0;
    let mut push = |count| {
        for _ in 0..count {
            player.push(vec![0; 960], time);
            time += 10;
        }
    };
    push(80);
    let mut deadline = Instant::now();
    let mut warmed = None;
    for batch in 0..24 {
        deadline += Duration::from_millis(100);
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        if batch == 7 {
            warmed = Some(player.stats());
        }
        push(10);
    }
    let warm = warmed.unwrap();
    let end = player.stats();
    assert_eq!(end.device_error, 0, "{end:?}");
    assert!(warm.worker_full + warm.ring_full > 0, "{warm:?}");
    assert_eq!(
        end.dropped,
        end.worker_full + end.ring_full + end.late + end.unavailable
    );
    assert!(end.dropped - warm.dropped < 5, "{warm:?} -> {end:?}");
    assert!(end.returned - warm.returned >= 148, "{warm:?} -> {end:?}");
}
