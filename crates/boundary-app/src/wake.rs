//! When the window draws.
//!
//! Every frame is drawn in full. On a machine with no graphics driver, such
//! as a virtual machine, that is Mesa's software rasterizer on every core,
//! so a window that redraws ten times a second with nothing on it keeps a
//! quarter of a core busy. The window therefore draws when something happens
//! (input, an event from a session or the listener, a new remote frame), and
//! keeps a timer only while it shows something that changes with no event
//! behind it: another computer's screen, a connection or a code request
//! under way, or the minutes left on a code.
//!
//! A redraw is not free for a helper watching this computer either. Windows
//! reports the whole window as drawn each time it is presented, changed or
//! not. On a laptop where this window covered half the screen it redrew once
//! a second while idle and ten times a second while a helper was connected,
//! and the host sent each as motion. Checks with no event of their own (the
//! lock screen, a macOS permission) therefore run off the window's thread
//! and wake it only when their answer changes ([`watch_checks`]).

use eframe::egui;
use std::time::Duration;
use tokio::sync::{mpsc, watch};

/// What the app is doing, for how often it has to look again.
#[derive(Debug, Default, Clone, Copy)]
pub struct Load {
    /// Showing another computer's screen, as its helper.
    pub viewing: bool,
    /// Connecting to another computer as its helper.
    pub connecting: bool,
    /// A code being registered or looked up.
    pub codes: bool,
    /// How long the code or invitation on show is good for, while one is.
    pub expires_in: Option<Duration>,
}

/// How long the window may wait before drawing again when nothing wakes
/// it, or `None` to wait for the next event however long that is.
pub fn interval(load: Load) -> Option<Duration> {
    if load.viewing || load.connecting || load.codes {
        Some(Duration::from_millis(100))
    } else {
        load.expires_in.and_then(next_minute)
    }
}

/// How long until the minutes left, rounded up as the window shows them,
/// go down by one, or `None` once they are gone.
fn next_minute(left: Duration) -> Option<Duration> {
    if left.is_zero() {
        return None;
    }
    let minute = Duration::from_secs(60);
    let shown = left.as_secs().div_ceil(60).max(1) as u32;
    // Just past the change, so the frame then shows the new number.
    let change = left.saturating_sub(minute * (shown - 1));
    Some((change + Duration::from_millis(50)).min(minute))
}

/// Ask `probe` every `every` on a thread of its own, and wake the window
/// when its answer changes, and once more a little later for the checks in
/// the window that run at most once a second.
pub fn watch_checks<T: PartialEq + Send + 'static>(
    ctx: egui::Context,
    every: Duration,
    probe: impl Fn() -> T + Send + 'static,
) {
    let _ = std::thread::Builder::new()
        .name("window-checks".into())
        .spawn(move || {
            let mut last = probe();
            loop {
                std::thread::sleep(every);
                let now = probe();
                if now != last {
                    last = now;
                    ctx.request_repaint();
                    ctx.request_repaint_after(every + Duration::from_millis(100));
                }
            }
        });
}

/// Ask for the next frame by what `load` needs. Called once per pass.
pub fn schedule(ctx: &egui::Context, load: Load) {
    if let Some(after) = interval(load) {
        ctx.request_repaint_after(after);
    }
}

/// Pass a channel's items on unchanged, waking the window for each one, so
/// it reads them as they arrive rather than on a timer.
pub fn relay<T: Send + 'static>(
    mut items: mpsc::Receiver<T>,
    ctx: egui::Context,
) -> mpsc::Receiver<T> {
    let (tx, rx) = mpsc::channel(32);
    tokio::spawn(async move {
        while let Some(item) = items.recv().await {
            if tx.send(item).await.is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
    rx
}

/// What the window shows of `value`, as `shown` makes it from each new value
/// and what was shown before, passed on and waking the window only when it
/// differs. A value that is sent again unchanged, or that changes in a way
/// the window does not show, draws nothing.
pub fn shown<T, K>(
    mut value: watch::Receiver<T>,
    ctx: egui::Context,
    mut shown: impl FnMut(&T, &K) -> K + Send + 'static,
) -> watch::Receiver<K>
where
    T: Send + Sync + 'static,
    K: PartialEq + Default + Send + Sync + 'static,
{
    let (tx, rx) = watch::channel(K::default());
    tokio::spawn(async move {
        loop {
            let next = shown(&value.borrow_and_update(), &tx.borrow());
            if tx.send_if_modified(|old| {
                let changed = *old != next;
                if changed {
                    *old = next;
                }
                changed
            }) {
                ctx.request_repaint();
            }
            if value.changed().await.is_err() || tx.is_closed() {
                break;
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The soonest frame `schedule` asks for, or `Duration::MAX` for none.
    fn delay(load: Load) -> Duration {
        let ctx = egui::Context::default();
        let asked = Arc::new(std::sync::Mutex::new(Duration::MAX));
        let seen = asked.clone();
        ctx.set_request_repaint_callback(move |info| {
            let mut soonest = seen.lock().unwrap();
            *soonest = (*soonest).min(info.delay);
        });
        // egui asks for a frame or two of its own after the first ones.
        for _ in 0..3 {
            let _ = ctx.run_logic(&egui::RawInput::default(), |_| {});
        }
        *asked.lock().unwrap() = Duration::MAX;
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| schedule(ctx, load));
        *asked.lock().unwrap()
    }

    /// egui takes the expected time to draw a frame off a delay.
    fn near(got: Duration, want: Duration) -> bool {
        got <= want && got + Duration::from_millis(50) >= want
    }

    #[test]
    fn an_idle_window_asks_for_no_frames() {
        assert_eq!(interval(Load::default()), None);
        assert_eq!(delay(Load::default()), Duration::MAX);
    }

    #[test]
    fn a_screen_or_a_request_keeps_the_window_current() {
        for load in [
            Load {
                viewing: true,
                ..Load::default()
            },
            Load {
                connecting: true,
                ..Load::default()
            },
            Load {
                codes: true,
                ..Load::default()
            },
        ] {
            assert!(near(delay(load), Duration::from_millis(100)), "{load:?}");
        }
    }

    /// A code on show draws again when its minutes go down, not every
    /// second.
    #[test]
    fn a_code_draws_again_when_its_minutes_go_down() {
        let secs = Duration::from_secs;
        let waiting = Load {
            expires_in: Some(secs(570)),
            ..Load::default()
        };
        // Nine and a half minutes shows "10 minutes" for 30 seconds more.
        assert!(near(delay(waiting), secs(30) + Duration::from_millis(50)));
        assert_eq!(next_minute(secs(600)), Some(secs(60)));
        assert_eq!(next_minute(secs(61)), Some(Duration::from_millis(1050)));
        assert_eq!(
            next_minute(Duration::from_millis(500)),
            Some(Duration::from_millis(550))
        );
        assert_eq!(next_minute(Duration::ZERO), None);
    }

    #[test]
    fn a_check_wakes_the_window_only_when_its_answer_changes() {
        let (ctx, wakes) = counted();
        let answer = Arc::new(AtomicUsize::new(0));
        let probe = answer.clone();
        watch_checks(ctx, Duration::from_millis(10), move || {
            probe.load(Ordering::Relaxed)
        });
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        answer.store(1, Ordering::Relaxed);
        let start = std::time::Instant::now();
        while wakes.load(Ordering::Relaxed) == 0 && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(wakes.load(Ordering::Relaxed) >= 1);
    }

    fn counted() -> (egui::Context, Arc<AtomicUsize>) {
        let ctx = egui::Context::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = wakes.clone();
        ctx.set_request_repaint_callback(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        (ctx, wakes)
    }

    #[tokio::test]
    async fn an_item_wakes_the_window_and_arrives_unchanged() {
        let (ctx, wakes) = counted();
        let (tx, inner) = mpsc::channel(4);
        let mut rx = relay(inner, ctx);
        tx.send(7u32).await.unwrap();
        let got = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap();
        assert_eq!(got, Some(7));
        drop(tx);
        let end = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap();
        assert_eq!(end, None);
        assert!(wakes.load(Ordering::Relaxed) >= 1);
    }

    #[tokio::test]
    async fn only_a_change_the_window_shows_wakes_it() {
        let (ctx, wakes) = counted();
        let (tx, rx) = watch::channel(0u32);
        // The window shows tens: 1 to 9 look the same as 0.
        let mut out = shown(rx, ctx, |v: &u32, _: &u32| v / 10);
        let settle = || tokio::time::sleep(Duration::from_millis(100));
        settle().await;
        // Sent again unchanged, as the link's state is every second, and
        // changed in a way not shown: no frame.
        tx.send(0).unwrap();
        settle().await;
        tx.send(7).unwrap();
        settle().await;
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        tx.send(12).unwrap();
        tokio::time::timeout(Duration::from_secs(5), out.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*out.borrow(), 1);
        assert!(wakes.load(Ordering::Relaxed) >= 1);
    }
}
