//! Show each of this computer's displays in turn, the way a session does for
//! a helper who chooses another: list them, switch, capture one screen from
//! each and point at its middle. Prints sizes, how bright each screen is on
//! average and how long everything took. Writes no pictures. The pointer
//! goes back to where it was at the end.
//!
//! ```sh
//! cargo run -p boundary-platform --example display_switch
//! ```
use anyhow::{Context, Result};
use boundary_session::{Desktop, Frame, HostDisplays, Input};
use enigo::{Coordinate, Enigo, Mouse, Settings};
use std::time::{Duration, Instant};

/// How long a display may take to hand over its first screen.
const FIRST: Duration = Duration::from_secs(5);

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// The average of every colour of every pixel, from 0 for black to 255.
fn brightness(frame: &Frame) -> f64 {
    let sum: u64 = frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| u64::from(p[0]) + u64::from(p[1]) + u64::from(p[2]))
        .sum();
    sum as f64 / (frame.rgba.len() / 4 * 3).max(1) as f64
}

/// The first screen of the display shown, captured on a capturer of its own
/// where the desktop has one, as in a session.
fn first_screen(desktop: &mut dyn Desktop) -> Result<Frame> {
    let mut apart = desktop.capture_thread().map(|make| make()).transpose()?;
    let began = Instant::now();
    while began.elapsed() < FIRST {
        let frame = match apart.as_mut() {
            Some(capture) => capture.capture_changed()?,
            None => desktop.capture_changed()?,
        };
        if let Some(frame) = frame {
            return Ok(frame);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    anyhow::bail!("No screen in {FIRST:?}")
}

/// How long asking for the displays takes, which a session does every few
/// seconds on the thread that types.
fn time_listing(desktop: &mut dyn Desktop) -> Option<HostDisplays> {
    let first = Instant::now();
    let listed = desktop.displays();
    let first = ms(first);
    let mut times: Vec<f64> = (0..200)
        .map(|_| {
            let began = Instant::now();
            let _ = desktop.displays();
            ms(began)
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!(
        "displays(): first {first:.3} ms, then median {:.3} ms, worst {:.3} ms of {}",
        times[times.len() / 2],
        times[times.len() - 1],
        times.len()
    );
    listed
}

fn main() -> Result<()> {
    for display in boundary_platform::displays()? {
        println!("listed {} {}", display.id, display.name);
    }
    let mut desktop = boundary_platform::open_primary()?;
    let Some(all) = time_listing(desktop.as_mut()) else {
        println!("This desktop offers no choice of display");
        return Ok(());
    };
    for d in &all.displays {
        println!(
            "display {} {:?} at {},{} size {}x{}{}{}",
            d.id,
            d.name,
            d.x,
            d.y,
            d.width,
            d.height,
            if d.primary { " main" } else { "" },
            if d.id == all.shown { " shown" } else { "" }
        );
    }
    anyhow::ensure!(
        desktop.show_display(u32::MAX).is_err(),
        "A display that does not exist was shown"
    );

    let pointer = Enigo::new(&Settings::default());
    if let Err(error) = &pointer {
        println!("The pointer cannot be read here: {error}");
    }
    let before = pointer.as_ref().ok().and_then(|p| p.location().ok());
    let mut wrong = 0;
    // Ends on the main display again.
    for d in all.displays.iter().skip(1).chain(all.displays.first()) {
        let began = Instant::now();
        desktop
            .show_display(d.id)
            .with_context(|| format!("show {}", d.name))?;
        let switched = ms(began);
        let shown = desktop.displays().context("No displays any more")?.shown;
        let began = Instant::now();
        match first_screen(desktop.as_mut()) {
            Ok(frame) => println!(
                "{}: show_display() {switched:.1} ms, first screen {:.1} ms later, {}x{}, brightness {:.1}",
                d.name,
                ms(began),
                frame.width,
                frame.height,
                brightness(&frame)
            ),
            Err(error) => {
                wrong += 1;
                println!(
                    "{}: show_display() {switched:.1} ms, no screen: {error:#}",
                    d.name
                );
            }
        }
        if shown != d.id {
            wrong += 1;
            println!("{}: WRONG, {shown} is shown", d.name);
        }
        if let Err(error) = desktop.input(Input::Move { x: 0.5, y: 0.5 }) {
            wrong += 1;
            println!("{}: the pointer did not move: {error:#}", d.name);
            continue;
        }
        std::thread::sleep(Duration::from_millis(150));
        if let Some(Ok((x, y))) = pointer.as_ref().ok().map(|p| p.location()) {
            let middle = (d.x + d.width as i32 / 2, d.y + d.height as i32 / 2);
            let near = (x - middle.0).abs() <= 1 && (y - middle.1).abs() <= 1;
            if !near {
                wrong += 1;
            }
            println!(
                "{}: pointer at {x},{y}, middle {},{}{}",
                d.name,
                middle.0,
                middle.1,
                if near { "" } else { " WRONG" }
            );
        }
    }
    if let (Ok(mut pointer), Some((x, y))) = (pointer, before) {
        let _ = pointer.move_mouse(x, y, Coordinate::Abs);
    }
    anyhow::ensure!(wrong == 0, "{wrong} checks failed");
    println!("All displays shown");
    Ok(())
}
