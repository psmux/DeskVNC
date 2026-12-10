//! What the capture says changed on a screen, against what really did.
//!
//! cargo run --release -p boundary-platform --example damage_watch [seconds]
//!
//! Captures the primary display the way the host does, as often as it would
//! while the screen is busy, and prints a line for each new screen: how many
//! rectangles the backend said changed and their share of the screen, the
//! box around them, and how many pixels really differ from the screen before
//! and by how much. A still desktop whose backend reports large changes while
//! few pixels move is a desktop the host sends as video for nothing.
//!
//! On Windows it has to run in the signed in session, for example from a
//! scheduled task with /IT, to see the desktop.
use boundary_session::Rect;
use std::time::{Duration, Instant};

fn main() -> anyhow::Result<()> {
    let seconds: u64 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(60);
    let displays = boundary_platform::displays()?;
    let display = displays
        .first()
        .ok_or_else(|| anyhow::anyhow!("no display"))?;
    println!("display {} {}", display.id, display.name);
    let mut capturer = boundary_platform::Capturer::new(display.id)?;
    let start = Instant::now();
    let mut last: Option<boundary_session::Frame> = None;
    let (mut screens, mut said_big, mut really_big) = (0u64, 0u64, 0u64);
    while start.elapsed() < Duration::from_secs(seconds) {
        let Some(frame) = capturer.capture_changed()? else {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        };
        let damage = capturer.capture_damage();
        let total = frame.width as u64 * frame.height as u64;
        let (count, area, bound) = match &damage {
            Some(rects) => (rects.len(), area(rects), bounds(rects)),
            None => (0, total, None),
        };
        let (moved, peak, moved_box) = match &last {
            Some(last) if last.width == frame.width && last.height == frame.height => {
                moved(last, &frame)
            }
            _ => (total, 255, None),
        };
        screens += 1;
        let said = area as f64 / total as f64;
        let real = moved as f64 / total as f64;
        said_big += (said >= 0.25) as u64;
        really_big += (real >= 0.25) as u64;
        println!(
            "{:>8.1} ms {}x{} {} said rects={count} share={said:.3} box={} | moved={moved} share={real:.4} peak={peak} box={}",
            start.elapsed().as_secs_f64() * 1000.0,
            frame.width,
            frame.height,
            capturer.backend(),
            show(bound),
            show(moved_box),
        );
        last = Some(frame);
    }
    println!(
        "{screens} new screens in {seconds} s; said a quarter or more changed: {said_big}; really changed a quarter or more: {really_big}"
    );
    Ok(())
}

/// A box as left, top, right and bottom.
type Box4 = (u32, u32, u32, u32);

fn area(rects: &[Rect]) -> u64 {
    rects.iter().map(|r| r.width as u64 * r.height as u64).sum()
}

fn bounds(rects: &[Rect]) -> Option<Box4> {
    rects.iter().fold(None, |acc, r| {
        let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.width, r.y + r.height);
        Some(match acc {
            None => (x0, y0, x1, y1),
            Some((a, b, c, d)) => (a.min(x0), b.min(y0), c.max(x1), d.max(y1)),
        })
    })
}

fn show(b: Option<Box4>) -> String {
    b.map_or("-".into(), |(x0, y0, x1, y1)| {
        format!("{x0},{y0}..{x1},{y1}")
    })
}

/// Pixels that differ, the largest difference of one channel, and the box
/// around them.
fn moved(a: &boundary_session::Frame, b: &boundary_session::Frame) -> (u64, u8, Option<Box4>) {
    let w = a.width as usize;
    let (mut n, mut peak, mut bound) = (0u64, 0u8, None::<(u32, u32, u32, u32)>);
    for (i, (p, q)) in a
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.rgba.as_chunks::<4>().0)
        .enumerate()
    {
        if p[..3] == q[..3] {
            continue;
        }
        n += 1;
        for c in 0..3 {
            peak = peak.max(p[c].abs_diff(q[c]));
        }
        let (x, y) = ((i % w) as u32, (i / w) as u32);
        bound = Some(match bound {
            None => (x, y, x + 1, y + 1),
            Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1)),
        });
    }
    (n, peak, bound)
}
