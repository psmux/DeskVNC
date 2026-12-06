use remote_audio::playout::{OutputState, Playout};

#[test]
fn bursty_stereo_playout_preserves_order_and_refills_after_an_underrun() {
    let mut buffer = Playout::default();
    let packet: Vec<i16> = (1..=240).flat_map(|x| [x, -x]).collect();
    let mut output = [0.; 960]; // 10 ms output callback, 5 ms network packets.
    for _ in 0..5 {
        buffer.push(&packet);
    }
    buffer.render(&mut output);
    assert!(output.iter().all(|&s| s == 0.));
    assert_eq!(buffer.stats().queued_frames, 1200);
    buffer.push(&packet);
    for _ in 0..3 {
        buffer.render(&mut output);
        for (got, want) in output.iter().zip(packet.iter().cycle()) {
            assert_eq!(*got, f32::from(*want) / 32768.);
        }
    }
    buffer.render(&mut output);
    assert_eq!(buffer.stats().underruns, 1);
    assert_eq!(buffer.stats().rendered_frames, 1440);
    assert_eq!(buffer.stats().peak, 240);
    assert_eq!(buffer.stats().state, OutputState::Buffering);
    buffer.push(&packet);
    buffer.render(&mut output);
    assert!(output.iter().all(|&s| s == 0.));
    assert_eq!(buffer.stats().underruns, 1);
    assert_eq!(buffer.stats().reserve_frames, 2160);
    for _ in 0..8 {
        buffer.push(&packet);
    }
    buffer.render(&mut output);
    assert_eq!(buffer.stats().state, OutputState::Playing);
}

#[test]
fn overflowing_pcm_keeps_recent_complete_stereo_frames_and_counts_the_discard() {
    let mut buffer = Playout::default();
    buffer.push(&[7; 480]);
    let data: Vec<i16> = (0..8000).flat_map(|n| [n, -n]).collect();
    buffer.push(&data);
    let stats = buffer.stats();
    assert_eq!(stats.queued_frames, 7680);
    assert_eq!(stats.discarded_frames, 560);
    let mut out = [0.; 2];
    buffer.render(&mut out);
    assert_eq!(out, [320. / 32768., -320. / 32768.]);
}
