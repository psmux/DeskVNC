//! Measure Boundary, VNC and RDP against the same stage, the same way.
//!
//! ```sh
//! # Loopback: a Boundary host drawing the stage offscreen in this process.
//! remote-bench loopback [--size 1920x1080] [--label mac-loopback]
//!
//! # A Boundary host on the machine being measured, sharing its real screen.
//! remote-bench host [--bind 10.0.0.9]                 # prints INVITATION
//! remote-bench host --synthetic --control 10.0.0.5:47800  # offscreen stage
//!
//! # The measuring client. Start bench-stage on the host with
//! # --control <this machine>:47800 first.
//! remote-bench run --proto vnc --target 10.0.0.9:5900 [--password p]
//! remote-bench run --proto rdp --target 10.0.0.9:3389 --user u --password p
//! remote-bench run --proto boundary --target <invitation>|@host-output.log
//! # --listen 127.0.0.1 for a stage on this machine, which no firewall
//! # asks about; the stage then dials 127.0.0.1:47800.
//!
//! # Time a desktop switch: log every update a helper gets (see watch.rs).
//! remote-bench watch --target @host-output.log [--secs 60] [--cmd keys.txt]
//!
//! # Windows, as SYSTEM: start a program as SYSTEM in a session.
//! remote-bench system-spawn --session 1 --args "host --follow" [--exe path]
//!
//! # A host's input path alone, as a helper's events reach it: through the
//! # service's SYSTEM copy where the host routes them there. Each step is
//! # move:X,Y  click:X,Y (fractions of the primary display)  text:WORDS
//! # key:Enter|Tab|Escape|Delete|Control|Alt  up:KEY  wait:MS
//! # moves:N  keys:N (timed rates)
//! remote-bench input-probe [--no-elevated] [--no-secure] click:0.5,0.5 text:hi
//!
//! # Someone else's client, full screen on DISPLAY, read off that display.
//! DISPLAY=:20 remote-bench run --proto local --as rdp --client "FreeRDP 3.15"
//! ```
//!
//! Every run writes `<label>.json` (summary and raw samples) and
//! `<label>.csv` (one row per sample) into `--out`, default
//! `docs/benchmarks/raw`.
mod fb;
mod local;
mod measure;
mod negotiated;
mod stage;
mod watch;

use anyhow::{Context, Result, bail};
use boundary_session::{Approval, Event, HostOptions};
use std::time::Duration;

pub fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

pub fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn size(args: &[String]) -> (u32, u32) {
    arg(args, "--size")
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((1920, 1080))
}

fn host_options(args: &[String]) -> Result<HostOptions> {
    Ok(match arg(args, "--bind") {
        Some(ip) => HostOptions {
            relay: false,
            relay_url: None,
            bind_ip: Some(ip.parse().context("--bind address")?),
        },
        None => HostOptions::default(),
    })
}

/// Serve a Boundary host, approving control for whoever arrives, and print
/// the invitation on stdout. `desktop` is made when the helper is let in.
fn serve<F>(options: HostOptions, desktop: F) -> tokio::sync::oneshot::Receiver<String>
where
    F: FnOnce() -> Result<Box<dyn boundary_session::Desktop>> + Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut session = boundary_session::host(options, desktop);
    tokio::spawn(async move {
        let mut tx = Some(tx);
        while let Some(event) = session.events.recv().await {
            match event {
                Event::Invitation(ticket) => {
                    println!("INVITATION {ticket}");
                    if let Some(tx) = tx.take() {
                        let _ = tx.send(ticket);
                    }
                }
                Event::Approval { answer, .. } => {
                    let _ = answer.send(Approval::Control);
                }
                Event::Finished(result) => {
                    eprintln!("host finished: {result:?}");
                    break;
                }
                _ => {}
            }
        }
    });
    rx
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    negotiated::install();
    match args.first().map(String::as_str) {
        Some("loopback") => {
            let (w, h) = size(&args);
            let offscreen = stage::Offscreen::new(w, h);
            let shared = offscreen.clone();
            let ticket = serve(host_options(&args)?, move || {
                Ok(Box::new(stage::OffscreenDesktop::new(shared)))
            })
            .await?;
            let config = measure::Config::from_args(&args, "boundary", ticket)?;
            measure::run(config, async { Ok(stage::Stage::Local(offscreen)) }).await
        }
        #[cfg(windows)]
        Some("system-spawn") => {
            // As the DeskVNC service does, start a copy of a program as
            // SYSTEM in a session. Must itself run as SYSTEM, as from a
            // scheduled task.
            let session: u32 = arg(&args, "--session").context("--session")?.parse()?;
            let rest = arg(&args, "--args").context("--args")?;
            let exe = match arg(&args, "--exe") {
                Some(e) => std::path::PathBuf::from(e),
                None => std::env::current_exe()?,
            };
            let child = boundary_platform::system::spawn_in_session(session, &exe, &rest, &[])?;
            std::mem::forget(child);
            Ok(())
        }
        // As DeskVNC's service does beside a signed in person: serve the
        // secure desktop to a host in this session. Run as SYSTEM, through
        // system-spawn.
        #[cfg(windows)]
        Some("secure-helper") => boundary_platform::secure::serve(),
        Some("host") => {
            #[cfg(windows)]
            if flag(&args, "--follow") {
                boundary_platform::system::follow_input_desktop();
            }
            let synthetic = flag(&args, "--synthetic");
            let (w, h) = size(&args);
            let _ticket = if synthetic {
                let offscreen = stage::Offscreen::new(w, h);
                // The offscreen stage answers the client's link as the stage
                // window does, so a remote run gets its clocks synced.
                if let Some(addr) = arg(&args, "--control") {
                    stage::dial(addr, offscreen.clone());
                }
                serve(host_options(&args)?, move || {
                    Ok(Box::new(stage::OffscreenDesktop::new(offscreen)))
                })
            } else {
                serve(host_options(&args)?, boundary_platform::open_primary)
            };
            let secs: u64 = arg(&args, "--secs")
                .and_then(|s| s.parse().ok())
                .unwrap_or(900);
            tokio::time::sleep(Duration::from_secs(secs)).await;
            Ok(())
        }
        Some("input-probe") => input_probe(&args),
        Some("watch") => watch::watch(&args).await,
        Some("genvideo") => watch::genvideo(&args),
        Some("run") => {
            let proto = arg(&args, "--proto").context("--proto vnc|rdp|boundary")?;
            // A local run reads a display, so it has nothing to dial.
            let mut target = match arg(&args, "--target") {
                Some(t) => t,
                None if arg(&args, "--proto").as_deref() == Some("local") => String::new(),
                None => anyhow::bail!("--target"),
            };
            // `@file` takes the invitation from a host's output, so a script
            // need not pass a long token around.
            if let Some(path) = target.strip_prefix('@') {
                let text = std::fs::read_to_string(path).context("read the host's output")?;
                target = text
                    .lines()
                    .find_map(|l| l.strip_prefix("INVITATION "))
                    .context("no INVITATION line in that file")?
                    .trim()
                    .to_owned();
            }
            let config = measure::Config::from_args(&args, &proto, target)?;
            let port: u16 = arg(&args, "--control")
                .and_then(|p| p.parse().ok())
                .unwrap_or(47800);
            // Listen before connecting: over RDP to xrdp, the stage only
            // starts once the login the bench makes creates the desktop.
            let bind = arg(&args, "--listen").unwrap_or_else(|| "0.0.0.0".into());
            let listener = stage::Link::listen(&bind, port).await?;
            let link = async move {
                Ok(stage::Stage::Linked(
                    stage::Link::accept(listener, Duration::from_secs(120)).await?,
                ))
            };
            measure::run(config, link).await
        }
        _ => bail!("usage: remote-bench loopback | host | run (see the top of main.rs)"),
    }
}

/// Drive this computer's input as a host does for a helper, step by step,
/// and time each event: see the usage at the top.
fn input_probe(args: &[String]) -> Result<()> {
    use boundary_session::{Button, Input, Key};
    let mut desktop = boundary_platform::open_primary()?;
    desktop.limit(!flag(args, "--no-secure"), !flag(args, "--no-elevated"));
    let key = |name: &str| -> Result<Key> {
        Ok(match name {
            "Enter" => Key::Enter,
            "Tab" => Key::Tab,
            "Escape" => Key::Escape,
            "Delete" => Key::Delete,
            "Control" => Key::Control,
            "Alt" => Key::Alt,
            "Shift" => Key::Shift,
            "Left" => Key::Left,
            "Right" => Key::Right,
            other if other.len() == 1 => Key::Letter(other.chars().next().unwrap_or('a')),
            other => bail!("unknown key {other}"),
        })
    };
    let point = |text: &str| -> Result<(f32, f32)> {
        let (x, y) = text.split_once(',').context("X,Y")?;
        Ok((x.parse()?, y.parse()?))
    };
    let send =
        |desktop: &mut Box<dyn boundary_session::Desktop>, input: Input| -> Result<Duration> {
            let start = std::time::Instant::now();
            let done = desktop.input(input.clone());
            let took = start.elapsed();
            if let Err(error) = done {
                println!("REFUSED {input:?}: {error:#}");
            }
            Ok(took)
        };
    for step in args.iter().skip(1).filter(|a| a.contains(':')) {
        let (what, rest) = step.split_once(':').context("step")?;
        match what {
            "move" => {
                let (x, y) = point(rest)?;
                send(&mut desktop, Input::Move { x, y })?;
            }
            "click" => {
                let (x, y) = point(rest)?;
                let mut took = send(&mut desktop, Input::Move { x, y })?;
                took += send(
                    &mut desktop,
                    Input::Button {
                        button: Button::Left,
                        down: true,
                    },
                )?;
                took += send(
                    &mut desktop,
                    Input::Button {
                        button: Button::Left,
                        down: false,
                    },
                )?;
                println!("click {rest} in {} us", took.as_micros());
            }
            "text" => {
                let took = send(&mut desktop, Input::Text(rest.into()))?;
                println!("text {rest:?} in {} us", took.as_micros());
            }
            "key" => {
                let key = key(rest)?;
                send(&mut desktop, Input::Key { key, down: true })?;
                if !matches!(key, Key::Control | Key::Alt | Key::Shift) {
                    send(&mut desktop, Input::Key { key, down: false })?;
                }
            }
            "up" => {
                send(
                    &mut desktop,
                    Input::Key {
                        key: key(rest)?,
                        down: false,
                    },
                )?;
            }
            "wait" => std::thread::sleep(Duration::from_millis(rest.parse()?)),
            // What a helper would see now, as a PNG.
            "shot" => {
                // Captures for a second, which is also how a host learns
                // that the secure desktop has the input.
                let mut frame = None;
                for _ in 0..20 {
                    match desktop.capture_changed() {
                        Ok(Some(f)) => frame = Some(f),
                        Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                        Err(error) => println!("capture: {error:#}"),
                    }
                }
                println!("desktop kind {:?}", desktop.desktop_kind());
                match frame {
                    Some(frame) if !rest.is_empty() => {
                        image::RgbaImage::from_raw(frame.width, frame.height, frame.rgba)
                            .context("picture size")?
                            .save(rest)?;
                        println!("shot {rest} {}x{}", frame.width, frame.height);
                    }
                    _ => println!("no new picture"),
                }
            }
            "moves" | "keys" => {
                let n: u32 = rest.parse()?;
                let mut all = Vec::with_capacity(n as usize);
                for i in 0..n {
                    let input = if what == "moves" {
                        let f = 0.3 + 0.4 * (i % 100) as f32 / 100.0;
                        Input::Move { x: f, y: 0.5 }
                    } else {
                        Input::Key {
                            key: Key::Shift,
                            down: i % 2 == 0,
                        }
                    };
                    all.push(send(&mut desktop, input)?);
                }
                all.sort();
                let total: Duration = all.iter().sum();
                println!(
                    "{what}: {n} events, {:.0} per second, median {} us, p95 {} us, max {} us",
                    n as f64 / total.as_secs_f64().max(1e-9),
                    all[all.len() / 2].as_micros(),
                    all[all.len() * 95 / 100].as_micros(),
                    all[all.len() - 1].as_micros(),
                );
            }
            other => bail!("unknown step {other}"),
        }
    }
    send(&mut desktop, Input::Release)?;
    Ok(())
}
