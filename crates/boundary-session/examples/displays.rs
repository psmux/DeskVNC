//! Switch through every display of an unattended computer and measure it.
//!
//! ```sh
//! # This helper's ID, to pair on the computer first
//! cargo run -p boundary-session --example displays -- id helper.key
//! # Go through its displays twice, by machine ID, address or both
//! cargo run -p boundary-session --example displays -- helper.key <id@address>
//! ```
//!
//! It sends no input, and prints sizes, brightness and times, never a
//! picture.
use anyhow::{Context, Result, bail};
use boundary_session::{Abilities, Event, HostDisplays, HostOptions, Session, unattended};
use std::path::Path;
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [first, second] = args.as_slice() else {
        bail!("Give `id <key file>`, or a key file and a computer");
    };
    if first == "id" {
        let key = unattended::load_or_create_key(Path::new(second))?;
        println!("{}", unattended::machine_id(&key));
        return Ok(());
    }
    let mut session = unattended::connect_with(
        second.clone(),
        "Display check".into(),
        None,
        unattended::load_or_create_key(Path::new(first))?,
        HostOptions::default(),
        Abilities {
            displays: true,
            ..Abilities::default()
        },
    );
    let started = Instant::now();
    let list = told(&mut session).await?;
    println!("{} ms to the list", started.elapsed().as_millis());
    for d in &list.displays {
        println!(
            "display {} {:?} {}x{} at {},{} main={} shown={}",
            d.id,
            d.name,
            d.width,
            d.height,
            d.x,
            d.y,
            d.primary,
            d.id == list.shown
        );
    }
    look(&mut session, list.shown, Instant::now(), false).await?;
    for round in 1..=2 {
        for d in list.displays.iter().rev() {
            session.frames.borrow_and_update();
            let asked = Instant::now();
            session.show_display(d.id);
            let now = told(&mut session).await?;
            println!(
                "round {round}: asked for {}, shown {}, answer after {} ms",
                d.id,
                now.shown,
                asked.elapsed().as_millis()
            );
            if now.shown != d.id {
                bail!("The computer did not switch");
            }
            look(&mut session, d.id, asked, true).await?;
        }
    }
    session.show_display(u32::MAX);
    let now = told(&mut session).await?;
    println!("an unknown display: still shown {}", now.shown);
    session.stop();
    Ok(())
}

async fn told(session: &mut Session) -> Result<HostDisplays> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match session.events.recv().await {
                Some(Event::Displays(now)) => return Ok(now),
                Some(Event::Finished(Err(error))) => return Err(error),
                Some(Event::Finished(Ok(()))) | None => bail!("The session ended"),
                _ => {}
            }
        }
    })
    .await
    .context("Nothing was said about displays")?
}

/// Say what the picture is, once a new one came or there is one at all.
async fn look(session: &mut Session, id: u32, since: Instant, new: bool) -> Result<()> {
    let frame = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if (!new || session.frames.has_changed()?)
                && let Some(frame) = session.frames.borrow_and_update().clone()
            {
                return anyhow::Ok(frame);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("No picture came")??;
    let after = since.elapsed().as_millis();
    // Whatever the first picture was, the one a moment later is settled.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let settled = session.frames.borrow_and_update().clone().unwrap_or(frame);
    let luma = |p: &[u8; 4]| (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
    let pixels = settled.rgba.as_chunks::<4>().0;
    let mean = pixels.iter().map(luma).sum::<f64>() / pixels.len() as f64;
    let spread =
        (pixels.iter().map(|p| (luma(p) - mean).powi(2)).sum::<f64>() / pixels.len() as f64).sqrt();
    println!(
        "  display {id}: picture {}x{} after {after} ms, brightness {mean:.1}, spread {spread:.1}",
        settled.width, settled.height
    );
    Ok(())
}
