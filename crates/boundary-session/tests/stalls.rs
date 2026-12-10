//! A session over a healthy link survives either side being too busy to
//! run for longer than the host waits for a helper's ping. On a busy laptop
//! the host's whole process went unscheduled for seconds, and when it ran
//! again it took the helper's unread pings for silence and ended the
//! session with "Helper stopped responding".

use boundary_session::{Approval, Desktop, Event, Frame, HostOptions, Input, Session};
use std::time::Duration;
use tokio::runtime::Runtime;

struct Still;
impl Desktop for Still {
    fn capture(&mut self) -> anyhow::Result<Frame> {
        Ok(Frame {
            width: 128,
            height: 96,
            rgba: [90u8, 120, 150, 255].repeat(128 * 96),
        })
    }
    fn input(&mut self, _: Input) -> anyhow::Result<()> {
        Ok(())
    }
    fn release(&mut self) {}
}

/// A runtime of one thread, which a single blocking task stalls whole.
fn one_thread() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

fn local() -> HostOptions {
    HostOptions {
        relay: false,
        relay_url: None,
        bind_ip: None,
    }
}

/// The host and the helper connected, each on a runtime of its own.
fn connect(hosts: &Runtime, helpers: &Runtime) -> (Session, Session) {
    let mut host = {
        let _in = hosts.enter();
        boundary_session::host(local(), || Ok(Box::new(Still)))
    };
    let ticket = hosts.block_on(async {
        loop {
            if let Some(Event::Invitation(t)) = host.events.recv().await {
                break t;
            }
        }
    });
    let mut helper = {
        let _in = helpers.enter();
        boundary_session::viewer(ticket, "Stall test".into(), local())
    };
    hosts.block_on(async {
        loop {
            if let Some(Event::Approval { answer, .. }) = host.events.recv().await {
                let _ = answer.send(Approval::View);
                break;
            }
        }
    });
    helpers.block_on(async {
        loop {
            if let Some(Event::Connected { .. }) = helper.events.recv().await {
                break;
            }
        }
    });
    (host, helper)
}

/// What ended a session within `wait`, if anything did.
fn ended(runtime: &Runtime, session: &mut Session, wait: Duration) -> Option<String> {
    runtime.block_on(async {
        let end = tokio::time::Instant::now() + wait;
        loop {
            match tokio::time::timeout_at(end, session.events.recv()).await {
                Err(_) => return None,
                Ok(None) => return Some("events closed".into()),
                Ok(Some(Event::Finished(result))) => {
                    return Some(match result {
                        Ok(()) => "ended".into(),
                        Err(error) => format!("{error:#}"),
                    });
                }
                Ok(Some(_)) => {}
            }
        }
    })
}

/// The tests here hold threads for seconds on purpose: one at a time, so
/// neither is timed through the other's stall.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_host_too_busy_to_run_for_seconds_keeps_its_helper() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (hosts, helpers) = (one_thread(), one_thread());
    let (mut host, mut helper) = connect(&hosts, &helpers);
    std::thread::sleep(Duration::from_millis(1500));
    // The host's only thread is held for longer than it waits for a ping,
    // as when the machine gives its process no time.
    hosts.spawn(async { std::thread::sleep(Duration::from_millis(6500)) });
    std::thread::sleep(Duration::from_millis(6600));
    assert_eq!(ended(&hosts, &mut host, Duration::from_secs(3)), None);
    assert_eq!(
        ended(&helpers, &mut helper, Duration::from_millis(100)),
        None
    );
    host.stop();
    helper.stop();
}

/// A helper that is gone for good is still noticed: its process stalls
/// for longer than the host waits, and the host is running all along.
#[test]
fn a_helper_that_says_nothing_is_still_let_go() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (hosts, helpers) = (one_thread(), one_thread());
    let (mut host, _helper) = connect(&hosts, &helpers);
    helpers.spawn(async { std::thread::sleep(Duration::from_secs(13)) });
    let why = ended(&hosts, &mut host, Duration::from_secs(12));
    assert!(
        why.as_deref()
            .is_some_and(|w| w.contains("Helper stopped responding")),
        "{why:?}"
    );
}
