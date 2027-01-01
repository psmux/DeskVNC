//! Choosing between an unattended computer's displays, over a real
//! connection on this machine: what the helper is told, what it gets when it
//! asks for another, and who is never told at all.
use anyhow::{Result, bail};
use boundary_session::{
    Abilities, Approval, Capture, CaptureMaker, Desktop, Event, Frame, HostDisplay, HostDisplays,
    HostOptions, Input, Session,
    unattended::{self, Access, Notice, SecretKey},
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;

/// As in `unattended.rs`: on Windows only when asked for, since listening
/// there can raise the firewall's question on somebody's screen.
fn skipped() -> bool {
    cfg!(windows) && std::env::var_os("BOUNDARY_LISTEN_TESTS").is_none()
}
fn local() -> HostOptions {
    HostOptions {
        relay: false,
        ..HostOptions::default()
    }
}
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "boundary-displays-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const MAIN: u32 = 10;
const SIDE: u32 = 1;
/// A display that is listed and cannot be opened.
const BROKEN: u32 = 7;

fn listed() -> Vec<HostDisplay> {
    let one = |id, name: &str, x, width, height| HostDisplay {
        id,
        name: name.into(),
        x,
        y: 0,
        width,
        height,
        primary: id == MAIN,
    };
    vec![
        one(MAIN, "DISPLAY10", 0, 96, 64),
        one(SIDE, "DISPLAY1", -64, 64, 48),
        one(BROKEN, "DISPLAY7", 96, 64, 48),
    ]
}
/// Each display has its own size and its own grey, so a picture says which
/// one it is of.
fn picture(id: u32) -> Frame {
    let (width, height, grey) = if id == MAIN {
        (96, 64, 200)
    } else {
        (64, 48, 60)
    };
    Frame {
        width,
        height,
        rgba: [grey, grey, grey, 255].repeat((width * height) as usize),
    }
}

/// What reached the desktop: the display it was showing, and the event.
type Seen = Arc<Mutex<Vec<(u32, Input)>>>;

struct Two {
    shown: u32,
    /// Capture on a thread of its own, as on Windows.
    threaded: bool,
    seen: Seen,
}
struct Shot(u32);
impl Capture for Shot {
    fn capture_changed(&mut self) -> Result<Option<Frame>> {
        Ok(Some(picture(self.0)))
    }
}
impl Desktop for Two {
    fn capture(&mut self) -> Result<Frame> {
        Ok(picture(self.shown))
    }
    fn input(&mut self, input: Input) -> Result<()> {
        self.seen.lock().unwrap().push((self.shown, input));
        Ok(())
    }
    fn release(&mut self) {}
    fn capture_thread(&mut self) -> Option<CaptureMaker> {
        let id = self.shown;
        self.threaded
            .then(|| Box::new(move || Ok(Box::new(Shot(id)) as Box<dyn Capture>)) as CaptureMaker)
    }
    fn displays(&mut self) -> Option<HostDisplays> {
        Some(HostDisplays {
            displays: listed(),
            shown: self.shown,
        })
    }
    fn show_display(&mut self, id: u32) -> Result<()> {
        if id == BROKEN || !listed().iter().any(|d| d.id == id) {
            bail!("no such display");
        }
        self.shown = id;
        Ok(())
    }
}

struct Pair {
    helper: Session,
    /// The host's end, held for as long as the session should last.
    _held: Session,
    _listener: unattended::Listener,
    seen: Seen,
}

/// A paired helper connected to an unattended computer with [`Two`].
async fn connect(name: &str, threaded: bool, displays: bool, control: bool) -> Pair {
    let dir = scratch(name);
    let machine = unattended::load_or_create_key(&dir.join("machine.key")).unwrap();
    let key: SecretKey = unattended::load_or_create_key(&dir.join("helper.key")).unwrap();
    let access_path = dir.join("access.json");
    let mut access = Access::default();
    access.enabled = true;
    access
        .trust(&key.public().to_string(), "Alex", control)
        .unwrap();
    access.save(&access_path).unwrap();
    let seen = Seen::default();
    let mut listener = unattended::listen(local(), machine, access_path, {
        let seen = seen.clone();
        move || {
            Ok(Box::new(Two {
                shown: MAIN,
                threaded,
                seen: seen.clone(),
            }))
        }
    });
    let address = loop {
        match listener.notices.recv().await {
            Some(Notice::Ready { address, .. }) => break address,
            Some(Notice::Finished(result)) => panic!("listener ended: {result:?}"),
            _ => {}
        }
    };
    let helper = unattended::connect_to_with(
        Ok(address),
        "Alex".into(),
        None,
        key,
        local(),
        Abilities {
            displays,
            ..Abilities::default()
        },
    );
    let held = loop {
        match listener.notices.recv().await {
            Some(Notice::Connected { session, .. }) => break session,
            Some(Notice::Refused { reason, .. }) => panic!("refused: {reason}"),
            _ => {}
        }
    };
    Pair {
        helper,
        _held: held,
        _listener: listener,
        seen,
    }
}

/// The next list the helper is told.
async fn told(session: &mut Session) -> HostDisplays {
    timeout(Duration::from_secs(10), async {
        loop {
            match session.events.recv().await {
                Some(Event::Displays(now)) => return now,
                Some(Event::Finished(result)) => panic!("session ended: {result:?}"),
                None => panic!("session ended"),
                _ => {}
            }
        }
    })
    .await
    .expect("nothing said about the displays")
}

/// Wait for a picture of `id`, by its size and its grey.
async fn shows(session: &mut Session, id: u32) {
    let want = picture(id);
    timeout(Duration::from_secs(10), async {
        loop {
            if let Some(frame) = session.frames.borrow_and_update().as_ref()
                && (frame.width, frame.height) == (want.width, want.height)
                && frame.rgba[0].abs_diff(want.rgba[0]) <= 4
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no picture of display {id}"));
}

async fn switching(threaded: bool) {
    let name = if threaded { "threaded" } else { "single" };
    let mut pair = connect(name, threaded, true, true).await;
    let first = told(&mut pair.helper).await;
    assert_eq!(first.displays, listed());
    assert_eq!(first.shown, MAIN);
    shows(&mut pair.helper, MAIN).await;

    // There and back, on the same connection.
    for id in [SIDE, MAIN, SIDE] {
        pair.helper.show_display(id);
        assert_eq!(told(&mut pair.helper).await.shown, id);
        shows(&mut pair.helper, id).await;
    }

    // What is clicked now lands on the display now shown.
    pair.helper.input(Input::Move { x: 0.5, y: 0.5 }).unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some((shown, _)) = pair
                .seen
                .lock()
                .unwrap()
                .iter()
                .find(|(_, input)| matches!(input, Input::Move { .. }))
            {
                assert_eq!(*shown, SIDE);
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the move never reached the desktop");

    // A display that cannot be shown, and one that is not there: the helper
    // is told what it still sees, and the session goes on.
    for id in [BROKEN, 4242] {
        pair.helper.show_display(id);
        assert_eq!(told(&mut pair.helper).await.shown, SIDE);
    }
    pair.helper.show_display(MAIN);
    assert_eq!(told(&mut pair.helper).await.shown, MAIN);
    shows(&mut pair.helper, MAIN).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_switches_displays_without_connecting_again() {
    if !skipped() {
        switching(false).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_switches_displays_captured_on_a_thread_of_their_own() {
    if !skipped() {
        switching(true).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_that_may_only_watch_chooses_what_it_watches() {
    if skipped() {
        return;
    }
    let mut pair = connect("watch", false, true, false).await;
    assert_eq!(told(&mut pair.helper).await.shown, MAIN);
    pair.helper.show_display(SIDE);
    assert_eq!(told(&mut pair.helper).await.shown, SIDE);
    shows(&mut pair.helper, SIDE).await;
}

/// Everything the helper hears for a while, with the session still up after.
async fn hears_nothing_of_displays(session: &mut Session) {
    let heard = timeout(Duration::from_secs(2), async {
        loop {
            match session.events.recv().await {
                Some(Event::Displays(_)) => return "it was told of the displays",
                Some(Event::Finished(_)) | None => return "the session ended",
                _ => {}
            }
        }
    })
    .await;
    assert!(heard.is_err(), "{heard:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_that_does_not_know_of_displays_is_told_nothing() {
    if skipped() {
        return;
    }
    // An older helper ends the session on a message it does not know.
    let mut pair = connect("older", true, false, true).await;
    shows(&mut pair.helper, MAIN).await;
    // And asking anyway, as a host that never offered it is asked, is not
    // sent, since an older host would end the session on it too.
    pair.helper.show_display(SIDE);
    hears_nothing_of_displays(&mut pair.helper).await;
    shows(&mut pair.helper, MAIN).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_who_shares_one_screen_shares_only_that_one() {
    if skipped() {
        return;
    }
    let mut host = boundary_session::host(local(), || {
        Ok(Box::new(Two {
            shown: MAIN,
            threaded: false,
            seen: Seen::default(),
        }))
    });
    let ticket = loop {
        if let Some(Event::Invitation(ticket)) = host.events.recv().await {
            break ticket;
        }
    };
    let mut helper = boundary_session::viewer_with(
        ticket,
        "Alex".into(),
        local(),
        None,
        Abilities {
            displays: true,
            ..Abilities::default()
        },
    );
    loop {
        match host.events.recv().await {
            Some(Event::Approval { answer, .. }) => {
                let _ = answer.send(Approval::Control);
            }
            Some(Event::Connected { .. }) => break,
            Some(Event::Finished(result)) => panic!("session ended: {result:?}"),
            None => panic!("session ended"),
            _ => {}
        }
    }
    shows(&mut helper, MAIN).await;
    helper.show_display(SIDE);
    hears_nothing_of_displays(&mut helper).await;
    shows(&mut helper, MAIN).await;
}
