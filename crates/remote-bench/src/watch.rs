//! A passive Boundary client that logs every update with the wall clock,
//! the picture's mean brightness, a coarse hash and the stage code if one
//! shows, and sends keys asked for through a file. Used to time what a
//! helper sees across a desktop switch, such as a UAC prompt, where the
//! stage cannot be shown and the picture itself is the only clock.
//!
//! Lines on stdout: `U` an update, `K` a key sent, `E` a session event,
//! `N` a host notice, `S` stats, `P` a picture saved. Times are Unix
//! milliseconds, so they line up with a log written on the host.
//!
//! remote-bench watch --target <ticket>|@file [--secs 60] [--cmd path]
//! remote-bench genvideo --size 1920x1080 --frames 1800 > frames.rgba
use crate::arg;
use crate::fb::Framebuffer;
use anyhow::{Context, Result};
use remote_core::{ClientCommand, ConnectOptions, ProtocolDriver, SessionEvent};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn sample(fb: &Framebuffer) -> (f64, u64) {
    if fb.width == 0 || fb.height == 0 || fb.rgba.is_empty() {
        return (0.0, 0);
    }
    let (mut sum, mut n, mut hash) = (0u64, 0u64, 0xcbf29ce484222325u64);
    for gy in 0..48u32 {
        for gx in 0..64u32 {
            let x = (gx * fb.width / 64 + fb.width / 128).min(fb.width - 1);
            let y = (gy * fb.height / 48 + fb.height / 96).min(fb.height - 1);
            let i = ((y * fb.width + x) * 4) as usize;
            let (r, g, b) = (
                fb.rgba[i] as u64,
                fb.rgba[i + 1] as u64,
                fb.rgba[i + 2] as u64,
            );
            let l = (r * 299 + g * 587 + b * 114) / 1000;
            sum += l;
            n += 1;
            hash = (hash ^ (l >> 3)).wrapping_mul(0x100000001b3);
        }
    }
    (sum as f64 / n as f64, hash)
}

pub async fn watch(args: &[String]) -> Result<()> {
    let mut target = arg(args, "--target").context("--target")?;
    if let Some(path) = target.strip_prefix('@') {
        let text = std::fs::read_to_string(path).context("read the host's output")?;
        target = text
            .lines()
            .find_map(|l| l.strip_prefix("INVITATION "))
            .context("no INVITATION line")?
            .trim()
            .to_owned();
    }
    let secs: u64 = arg(args, "--secs")
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let cmd = arg(args, "--cmd");
    let (tx, mut events) = mpsc::channel(1024);
    let driver = boundary_driver::BoundaryDriver::default();
    let token = driver.prepare(target, "Watch".into())?;
    let mut options = ConnectOptions::boundary(String::new());
    options.host = token.clone();
    options.connect_timeout = Duration::from_secs(20);
    let handle = driver
        .spawn(token, options, tx)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let end = Instant::now() + Duration::from_secs(secs);
    let mut fb = Framebuffer::new();
    let mut map = None;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(end.into()) => break,
            _ = tick.tick() => {
                let Some(path) = cmd.as_deref() else { continue };
                let Ok(text) = std::fs::read_to_string(path) else { continue };
                let _ = std::fs::remove_file(path);
                for line in text.lines() {
                    let mut w = line.split_whitespace();
                    match (w.next(), w.next()) {
                        (Some("key"), Some(name)) => {
                            let (keysym, keycode) = match name {
                                "escape" => (0xff1b, 0x01),
                                "enter" => (0xff0d, 0x1c),
                                "tab" => (0xff09, 0x0f),
                                "left" => (0xff51, 0xe04b),
                                _ => continue,
                            };
                            for down in [true, false] {
                                let _ = handle.send(ClientCommand::Key { keysym, keycode: Some(keycode), down }).await;
                            }
                            println!("K {:.1} {name}", now_ms());
                        }
                        // Alt and a letter together, as Alt+Y on a UAC prompt.
                        (Some("alt"), Some(letter)) => {
                            let Some(c) = letter.chars().next() else { continue };
                            for (keysym, down) in [(0xffe9, true), (c as u32, true), (c as u32, false), (0xffe9, false)] {
                                let _ = handle.send(ClientCommand::Key { keysym, keycode: None, down }).await;
                            }
                            println!("K {:.1} alt+{c}", now_ms());
                        }
                        // Characters typed one key at a time.
                        (Some("type"), Some(text)) => {
                            for c in text.chars() {
                                for down in [true, false] {
                                    let _ = handle.send(ClientCommand::Key { keysym: c as u32, keycode: None, down }).await;
                                }
                            }
                            println!("K {:.1} type {text}", now_ms());
                        }
                        // A left click at a pixel of the picture.
                        (Some("click"), Some(x)) => {
                            let (Ok(x), Some(Ok(y))) = (x.parse::<u16>(), w.next().map(str::parse::<u16>)) else { continue };
                            for button_mask in [0, 1, 0] {
                                let _ = handle.send(ClientCommand::Pointer { x, y, button_mask }).await;
                                tokio::time::sleep(Duration::from_millis(30)).await;
                            }
                            println!("K {:.1} click {x} {y}", now_ms());
                        }
                        (Some("png"), Some(path)) => {
                            if let Some(img) = image::RgbaImage::from_raw(fb.width, fb.height, fb.rgba.clone()) {
                                let _ = img.save(path);
                                println!("P {:.1} {path}", now_ms());
                            }
                        }
                        (Some("quit"), _) => {
                            let _ = handle.send(ClientCommand::Disconnect).await;
                            return Ok(());
                        }
                        _ => {}
                    }
                }
            }
            event = events.recv() => {
                let Some(event) = event else { break };
                match event {
                    SessionEvent::StateChanged(state) => println!("E {:.1} state {state:?}", now_ms()),
                    SessionEvent::DesktopResize { width, height } => {
                        fb.resize(width as u32, height as u32);
                        map = None;
                        println!("E {:.1} resize {width}x{height}", now_ms());
                    }
                    SessionEvent::FramebufferUpdate { rects, .. } => {
                        let before = fb.kinds.get("h264").copied().unwrap_or(0);
                        let mut err = 0;
                        for rect in &rects {
                            if fb.apply(rect).is_err() { err += 1; }
                        }
                        let h264 = fb.kinds.get("h264").copied().unwrap_or(0) - before;
                        let t = now_ms();
                        let (luma, hash) = sample(&fb);
                        let mut code = map.and_then(|m| fb.view().code(&m));
                        if code.is_none() {
                            map = fb.view().locate();
                            code = map.and_then(|m| fb.view().code(&m));
                        }
                        match code {
                            Some(c) => println!("U {t:.1} n={} h264={h264} err={err} luma={luma:.1} hash={hash:016x} frame={} clock={} scene={}", rects.len(), c.frame, c.clock_ms, c.scene.name()),
                            None => println!("U {t:.1} n={} h264={h264} err={err} luma={luma:.1} hash={hash:016x}", rects.len()),
                        }
                    }
                    SessionEvent::Stats(s) => println!("S {:.1} rtt={:.1} bytes={} down_bps={:.0} fps={:.1} decode_ms={:.2}", now_ms(), s.rtt_ms, s.bytes_received, s.throughput_bps, s.fps, s.decode_ms),
                    SessionEvent::Error(e) => println!("E {:.1} error {e}", now_ms()),
                    SessionEvent::Protocol(remote_core::ProtocolEvent::BoundaryDesktop { secure }) => {
                        println!("N {:.1} desktop secure={secure}", now_ms())
                    }
                    SessionEvent::Protocol(remote_core::ProtocolEvent::BoundaryInput { trouble }) => {
                        println!("N {:.1} input {trouble:?}", now_ms())
                    }
                    _ => {}
                }
            }
        }
    }
    let _ = handle.send(ClientCommand::Disconnect).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    Ok(())
}

/// Raw RGBA frames of the stage's motion scene, 60 a second of clock, for
/// ffmpeg to make a video file a player can show.
pub fn genvideo(args: &[String]) -> Result<()> {
    use std::io::Write;
    let (w, h) = arg(args, "--size")
        .and_then(|s| {
            let (a, b) = s.split_once('x')?;
            Some((a.parse().ok()?, b.parse().ok()?))
        })
        .unwrap_or((1920u32, 1080u32));
    let frames: u32 = arg(args, "--frames")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1800);
    let layout = bench_stage::Layout::fit(w, h);
    let mut state = bench_stage::StageState::default();
    state.set_scene(bench_stage::Scene::Motion, 0);
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for n in 0..frames {
        let rgba = bench_stage::render_rgba(layout, &state, n, n * 1000 / 60);
        out.write_all(&rgba)?;
    }
    out.flush()?;
    Ok(())
}
