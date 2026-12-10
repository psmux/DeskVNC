//! Measuring Boundary's sound.
//!
//! ```text
//! sound_bench capture [bursts]
//!     Plays short quiet tone bursts on this computer and finds each in what
//!     the capture hands the session, decoded: the host's share of the delay
//!     (device to loopback, framing, Opus). Then counts what capture sends
//!     with nothing playing.
//! sound_bench host <seconds> <invitation file> [--music] [--motion]
//!     Hosts a session of this computer's screen and sound, letting the
//!     first helper in to watch. With --music it plays a quiet chord that
//!     moves, for the whole time. With --motion it shares a made up screen
//!     that moves all the time instead of the real one, so video flows
//!     without anything on the person's screen.
//! sound_bench listen <invitation file> <seconds> [--silent]
//!     Joins as a helper that takes video, unmutes at once and plays what
//!     comes (--silent: keeps time but plays nothing). Says how long sound
//!     took to start, then every ten seconds what the jitter buffer saw,
//!     the delay, the A/V offset and the bit rate; at the end mutes and
//!     checks the computer stopped sending.
//! ```
#[cfg(any(windows, target_os = "macos"))]
mod bench {
    use anyhow::{Context, Result, bail};
    use boundary_audio::{
        FRAME, SAMPLE_RATE,
        codec::{Decoder, Source},
    };
    use boundary_session::{Abilities, Approval, Event, HostOptions, Update};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// Loud enough to find, quiet enough not to bother anyone: -26 dBFS.
    const LEVEL: f32 = 0.05;
    const BURST: Duration = Duration::from_millis(30);

    /// A stream on the default output that plays `sound(sample index, rate)`
    /// and notes when each time in `marks`, in seconds from its start,
    /// reaches the speaker.
    fn play(
        sound: impl Fn(u64, u32) -> f32 + Send + 'static,
        marks: Vec<f64>,
    ) -> Result<(cpal::Stream, Arc<Mutex<Vec<Instant>>>, u32)> {
        let device = cpal::default_host()
            .default_output_device()
            .context("no output device")?;
        let config = device.default_output_config()?;
        if config.sample_format() != cpal::SampleFormat::F32 {
            bail!("output is not f32");
        }
        let config = config.config();
        let (rate, channels) = (config.sample_rate, config.channels as usize);
        let marks: Vec<u64> = marks.iter().map(|s| (s * rate as f64) as u64).collect();
        let played = Arc::new(Mutex::new(Vec::new()));
        let noted = played.clone();
        let mut index = 0u64;
        let stream = device.build_output_stream::<f32, _, _>(
            config,
            move |out: &mut [f32], info: &cpal::OutputCallbackInfo| {
                let stamp = info.timestamp();
                let ahead = stamp.playback.saturating_duration_since(stamp.callback);
                let now = Instant::now();
                for (n, frame) in out.chunks_mut(channels).enumerate() {
                    let i = index + n as u64;
                    if marks.contains(&i) {
                        let at = now + ahead + Duration::from_secs_f64(n as f64 / rate as f64);
                        noted.lock().unwrap().push(at);
                    }
                    frame.fill(sound(i, rate));
                }
                index += (out.len() / channels) as u64;
            },
            |e| eprintln!("output: {e}"),
            None,
        )?;
        stream.play()?;
        Ok((stream, played, rate))
    }

    pub fn capture(bursts: usize) -> Result<()> {
        let mut capture = boundary_audio::open_capture()?;
        // Bursts a second apart, from half a second in.
        let starts: Vec<f64> = (0..bursts).map(|n| 0.5 + n as f64).collect();
        let starts_for_sound = starts.clone();
        let (_stream, played, rate) = play(
            move |i, rate| {
                let t = i as f64 / rate as f64;
                starts_for_sound
                    .iter()
                    .find_map(|&s| {
                        (t >= s && t < s + BURST.as_secs_f64()).then(|| {
                            LEVEL * (((t - s) * 1000.0) as f32 * std::f32::consts::TAU).sin()
                        })
                    })
                    .unwrap_or(0.0)
            },
            starts,
        )?;
        println!("output runs at {rate} Hz");
        let mut decoder = Decoder::new()?;
        let mut out = vec![0.0f32; FRAME * 2];
        let mut found = Vec::new();
        let mut last_found: Option<Instant> = None;
        let mut packets = 0u64;
        let mut bytes = 0u64;
        let begun = Instant::now();
        let mut encode_wait = Duration::ZERO;
        while begun.elapsed() < Duration::from_millis(bursts as u64 * 1000 + 1500) {
            let asked = Instant::now();
            let Some(packet) = capture.next(Duration::from_millis(50))? else {
                continue;
            };
            encode_wait += asked.elapsed();
            packets += 1;
            bytes += packet.data.len() as u64;
            decoder.decode(Source::Packet(&packet.data), &mut out);
            if let Some(i) = out.iter().position(|s| s.abs() > LEVEL / 4.0) {
                let at =
                    packet.captured + Duration::from_secs_f64((i / 2) as f64 / SAMPLE_RATE as f64);
                if last_found.is_none_or(|l| at > l + Duration::from_millis(500)) {
                    found.push(at);
                    last_found = Some(at);
                }
            }
        }
        let played = played.lock().unwrap().clone();
        let mut delays: Vec<f64> = Vec::new();
        for p in &played {
            if let Some(f) = found.iter().find(|f| **f + Duration::from_millis(300) > *p) {
                delays.push(if *f >= *p {
                    f.duration_since(*p).as_secs_f64() * 1000.0
                } else {
                    -(p.duration_since(*f).as_secs_f64() * 1000.0)
                });
            }
        }
        delays.sort_by(f64::total_cmp);
        println!(
            "capture: {} bursts played, {} found; device to decoded capture ms: {:?}",
            played.len(),
            found.len(),
            delays
                .iter()
                .map(|d| (d * 10.0).round() / 10.0)
                .collect::<Vec<_>>()
        );
        if !delays.is_empty() {
            println!(
                "capture: p50 {:.1} ms, worst {:.1} ms",
                delays[delays.len() / 2],
                delays[delays.len() - 1]
            );
        }
        println!(
            "capture while playing: {packets} packets, {bytes} bytes in {:.1} s ({:.0} kbit/s of Opus)",
            begun.elapsed().as_secs_f64(),
            bytes as f64 * 8.0 / begun.elapsed().as_secs_f64() / 1000.0
        );
        drop(_stream);
        // Nothing playing now: what goes out?
        std::thread::sleep(Duration::from_millis(300));
        while capture.next(Duration::from_millis(1))?.is_some() {}
        let (mut idle_packets, mut idle_bytes) = (0u64, 0u64);
        let idle = Instant::now();
        while idle.elapsed() < Duration::from_secs(10) {
            if let Some(p) = capture.next(Duration::from_millis(50))? {
                idle_packets += 1;
                idle_bytes += p.data.len() as u64;
            }
        }
        println!("capture idle: {idle_packets} packets, {idle_bytes} bytes in 10 s");
        Ok(())
    }

    /// A quiet chord whose notes move every two seconds, with a soft attack.
    fn music(i: u64, rate: u32) -> f32 {
        let t = i as f32 / rate as f32;
        let bar = (t / 2.0) as u32 % 4;
        let roots = [220.0, 174.6, 261.6, 196.0];
        let root = roots[bar as usize];
        let env = ((t % 2.0) * 8.0).min(1.0) * (1.0 - (t % 2.0) / 2.5);
        let s = (t * root * std::f32::consts::TAU).sin()
            + 0.6 * (t * root * 1.26 * std::f32::consts::TAU).sin()
            + 0.5 * (t * root * 1.5 * std::f32::consts::TAU).sin();
        0.012 * env * s
    }

    /// A 1280 by 720 screen whose bands slide every 16 ms, like a video.
    struct Moving {
        n: u32,
        next: Instant,
    }

    impl Moving {
        fn new() -> Self {
            Self {
                n: 0,
                next: Instant::now(),
            }
        }
    }

    impl boundary_session::Desktop for Moving {
        fn capture(&mut self) -> Result<boundary_session::Frame> {
            std::thread::sleep(self.next.saturating_duration_since(Instant::now()));
            self.next = Instant::now() + Duration::from_millis(16);
            self.n += 1;
            let (w, h) = (1280u32, 720u32);
            let mut rgba = vec![255u8; (w * h * 4) as usize];
            for (i, p) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i as u32 % w, i as u32 / w);
                let v = ((x + y + self.n * 8) / 32 % 2 * 160 + 40) as u8;
                p[0] = v;
                p[1] = ((x + self.n * 3) % 256) as u8;
                p[2] = 255 - v;
            }
            Ok(boundary_session::Frame {
                width: w,
                height: h,
                rgba,
            })
        }
        fn input(&mut self, _: boundary_session::Input) -> Result<()> {
            Ok(())
        }
        fn release(&mut self) {}
        fn video(&self) -> Option<boundary_session::video::VideoEncoders> {
            Some(boundary_platform::video::encoders())
        }
    }

    pub async fn host(
        seconds: u64,
        invitation: &str,
        with_music: bool,
        motion: bool,
    ) -> Result<()> {
        boundary_audio::install_capture();
        let started = Instant::now();
        let mut session = if motion {
            // A screen of its own that moves all the time, encoded with this
            // machine's real encoder, so video flows without putting anything
            // on the person's screen.
            boundary_session::host(HostOptions::default(), || {
                Ok(Box::new(Moving::new()) as Box<dyn boundary_session::Desktop>)
            })
        } else {
            let display = boundary_platform::displays()?
                .first()
                .map(|d| d.id)
                .context("no display to share")?;
            boundary_session::host(HostOptions::default(), move || {
                boundary_platform::open(display)
            })
        };
        let _music = if with_music {
            Some(play(music, Vec::new())?.0)
        } else {
            None
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        let mut sending = session.sound_sending();
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                _ = tick.tick() => {
                    let (packets, bytes) = session.sound_counts();
                    println!("{:>6.1} s host: sending {}, {packets} packets, {bytes} bytes", started.elapsed().as_secs_f64(), *sending.borrow());
                }
                Ok(()) = sending.changed() => {
                    println!("{:>6.1} s host: sending {}", started.elapsed().as_secs_f64(), *sending.borrow_and_update());
                }
                event = session.events.recv() => match event {
                    Some(Event::Invitation(t)) => {
                        std::fs::write(invitation, &t)?;
                        println!("invitation written to {invitation}");
                    }
                    Some(Event::Approval { name, answer, .. }) => {
                        println!("{:>6.1} s host: letting {name} watch", started.elapsed().as_secs_f64());
                        let _ = answer.send(Approval::View);
                    }
                    Some(Event::Finished(result)) => {
                        println!("host finished: {result:?}");
                        break;
                    }
                    None => break,
                    _ => {}
                },
            }
        }
        let (packets, bytes) = session.sound_counts();
        println!(
            "host total: {packets} packets, {bytes} bytes in {:.1} s",
            started.elapsed().as_secs_f64()
        );
        session.stop();
        Ok(())
    }

    pub async fn listen(invitation: &str, seconds: u64, silent: bool) -> Result<()> {
        let ticket = std::fs::read_to_string(invitation)?.trim().to_string();
        let mut session = boundary_session::viewer_with(
            ticket,
            "Sound bench".into(),
            HostOptions::default(),
            None,
            Abilities {
                tools: false,
                video: true,
                clipboard: false,
                notices: false,
            },
        );
        let began = Instant::now();
        // Connected, and the computer has said whether it sends sound.
        let mut offered = session.sound_offered();
        loop {
            tokio::select! {
                event = session.events.recv() => match event {
                    Some(Event::Connected { .. }) => println!("{:>6.1} s connected", began.elapsed().as_secs_f64()),
                    Some(Event::Finished(r)) => bail!("ended before sound: {r:?}"),
                    None => bail!("ended"),
                    _ => {}
                },
                Ok(()) = offered.changed() => {
                    if offered.borrow_and_update().is_some() { break; }
                }
                _ = tokio::time::sleep(Duration::from_secs(60)) => bail!("no word on sound in 60 s"),
            }
        }
        println!("computer offers sound: {:?}", *offered.borrow());
        // Let the screen settle first, as a person would look before
        // unmuting.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let unmuted = Instant::now();
        // As the driver does: the computer first, the speakers meanwhile.
        session.set_listening(true);
        let player = Arc::new(
            tokio::task::spawn_blocking(move || {
                if silent {
                    boundary_audio::Player::open_silent()
                } else {
                    boundary_audio::Player::open()
                }
            })
            .await??,
        );
        let opened = unmuted.elapsed();
        session.set_audio_sink(Some(player.clone()));
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        tick.tick().await;
        let mut said_start = false;
        let (mut last_bytes, mut last_at) = (0u64, Instant::now());
        let end = tokio::time::Instant::now() + Duration::from_secs(seconds);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(end) => break,
                changed = session.frames.changed() => {
                    if changed.is_err() { bail!("session ended"); }
                    for update in session.updates() {
                        if let Update::Video(unit) = update
                            && let Some(captured) = unit.captured
                        {
                            player.video(captured, Instant::now());
                        }
                    }
                }
                event = session.events.recv() => match event {
                    Some(Event::Finished(r)) => bail!("ended: {r:?}"),
                    None => bail!("ended"),
                    _ => {}
                },
                _ = tick.tick() => {
                    let s = player.stats();
                    if !said_start {
                        said_start = true;
                        println!(
                            "unmute: speakers open {:.0} ms, first packet {:?} ms, first sound at speaker {:?} ms",
                            opened.as_secs_f64() * 1000.0,
                            s.first_packet.map(|f| f.duration_since(unmuted).as_millis()),
                            s.first_sound.map(|f| f.duration_since(unmuted).as_millis()),
                        );
                    }
                    let (_, bytes) = session.sound_counts();
                    let rate = (bytes - last_bytes) as f64 * 8.0 / last_at.elapsed().as_secs_f64() / 1000.0;
                    (last_bytes, last_at) = (bytes, Instant::now());
                    let rtt = session.connectivity.borrow().rtt;
                    println!(
                        "{:>6.1} s recv {} played {} late {} recovered {} concealed {} restarts {} dropped {} underruns {} | target {} ms device {:.1} ms delay {:.1} ms video {:?} av {:?} | {:.0} kbit/s | rtt {:?}",
                        began.elapsed().as_secs_f64(),
                        s.counts.received, s.counts.played, s.counts.late, s.counts.recovered, s.counts.concealed,
                        s.counts.restarts, s.counts.dropped, s.underruns, s.target_ms, s.device_ms, s.delay_ms,
                        s.video_ms.map(|v| (v * 10.0).round() / 10.0), s.av_offset_ms.map(|v| (v * 10.0).round() / 10.0),
                        rate, rtt,
                    );
                }
            }
        }
        // Mute: the computer should stop sending within a round trip.
        session.set_listening(false);
        session.set_audio_sink(None);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let (after, _) = session.sound_counts();
        tokio::time::sleep(Duration::from_secs(3)).await;
        let (later, _) = session.sound_counts();
        println!(
            "muted: {} packets arrived 0.5 to 3.5 s after mute",
            later - after
        );
        // Unmute again: the second start, with the machine warm.
        let again = Instant::now();
        session.set_listening(true);
        let player = Arc::new(
            tokio::task::spawn_blocking(move || {
                if silent {
                    boundary_audio::Player::open_silent()
                } else {
                    boundary_audio::Player::open()
                }
            })
            .await??,
        );
        session.set_audio_sink(Some(player.clone()));
        tokio::time::sleep(Duration::from_secs(3)).await;
        let s = player.stats();
        println!(
            "second unmute: first packet {:?} ms, first sound at speaker {:?} ms",
            s.first_packet.map(|f| f.duration_since(again).as_millis()),
            s.first_sound.map(|f| f.duration_since(again).as_millis()),
        );
        session.stop();
        Ok(())
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |n: usize| args.get(n).map(String::as_str);
    match arg(0) {
        Some("capture") => bench::capture(arg(1).and_then(|n| n.parse().ok()).unwrap_or(10)),
        Some("host") => {
            bench::host(
                arg(1).and_then(|n| n.parse().ok()).unwrap_or(120),
                arg(2).unwrap_or("invitation.txt"),
                args.iter().any(|a| a == "--music"),
                args.iter().any(|a| a == "--motion"),
            )
            .await
        }
        Some("listen") => {
            bench::listen(
                arg(1).unwrap_or("invitation.txt"),
                arg(2).and_then(|n| n.parse().ok()).unwrap_or(60),
                args.iter().any(|a| a == "--silent"),
            )
            .await
        }
        _ => anyhow::bail!(
            "usage: sound_bench capture [bursts] | host <s> <file> [--music] [--motion] | listen <file> <s> [--silent]"
        ),
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("sound_bench runs on Windows and macOS");
}
