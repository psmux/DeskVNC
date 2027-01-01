//! Video for part of the screen, end to end over a real connection on this
//! machine: a helper that says it draws video into part of the screen gets
//! pictures of only the part that moves, whole size or made smaller, and
//! drawing them where they say, stretched to fill their part, gives the
//! screen's own pixels there.
//!
//! In a file of its own, so the one test here can set
//! `BOUNDARY_VIDEO_SCALE` for the host with no other test reading the
//! environment meanwhile.

use boundary_session::{
    Abilities, Approval, Desktop, Event, Frame, HostOptions, Input, Rect, Session, Update,
    VideoUnit, video::VideoEncoders,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::{Duration, Instant};
use tokio::time::timeout;

const W: u32 = 320;
const H: u32 = 240;
/// The part of the screen that moves: six of its twenty 64 pixel tiles.
const PART: Rect = Rect {
    x: 64,
    y: 64,
    width: 192,
    height: 128,
};

/// Squares that slide along inside [`PART`], and colours that tell every
/// place on the screen from every other, so a picture drawn in the wrong
/// place or at the wrong size cannot pass for a right one.
fn picture(step: u32) -> Frame {
    Frame {
        width: W,
        height: H,
        rgba: (0..W * H)
            .flat_map(|i| {
                let (x, y) = (i % W, i / W);
                let inside = (PART.x..PART.x + PART.width).contains(&x)
                    && (PART.y..PART.y + PART.height).contains(&y);
                let v = if inside && ((x + step * 8) / 32 + y / 32).is_multiple_of(2) {
                    40
                } else if inside {
                    220
                } else {
                    100
                };
                [v, y as u8, (x / 2) as u8, 255]
            })
            .collect(),
    }
}

struct Moving {
    moving: Arc<AtomicBool>,
    step: Arc<AtomicU32>,
}
impl Desktop for Moving {
    fn capture(&mut self) -> anyhow::Result<Frame> {
        if self.moving.load(Ordering::SeqCst) {
            self.step.fetch_add(1, Ordering::SeqCst);
        }
        Ok(picture(self.step.load(Ordering::SeqCst)))
    }
    fn input(&mut self, _: Input) -> anyhow::Result<()> {
        Ok(())
    }
    fn release(&mut self) {}
    fn video(&self) -> Option<VideoEncoders> {
        Some(boundary_platform::video::software())
    }
}

struct Pair {
    host: Session,
    helper: Session,
    moving: Arc<AtomicBool>,
    step: Arc<AtomicU32>,
}
async fn connect() -> Pair {
    let moving = Arc::new(AtomicBool::new(false));
    let step = Arc::new(AtomicU32::new(0));
    let (m, s) = (moving.clone(), step.clone());
    let local = HostOptions {
        relay: false,
        relay_url: None,
        bind_ip: None,
    };
    let mut host = boundary_session::host(local.clone(), move || {
        Ok(Box::new(Moving { moving: m, step: s }))
    });
    let ticket = loop {
        if let Some(Event::Invitation(t)) = host.events.recv().await {
            break t;
        }
    };
    let mut helper = boundary_session::viewer_with(
        ticket,
        "Video area test".into(),
        local,
        None,
        Abilities {
            video: true,
            video_area: true,
            ..Abilities::default()
        },
    );
    loop {
        if let Some(Event::Approval { answer, .. }) = host.events.recv().await {
            let _ = answer.send(Approval::View);
            break;
        }
    }
    loop {
        if let Some(Event::Connected { .. }) = helper.events.recv().await {
            break;
        }
    }
    Pair {
        host,
        helper,
        moving,
        step,
    }
}

async fn gather(helper: &mut Session, wait: Duration) -> Vec<Update> {
    let end = Instant::now() + wait;
    let mut out = Vec::new();
    while let Ok(Ok(())) = tokio::time::timeout_at(end.into(), helper.frames.changed()).await {
        out.extend(helper.updates());
    }
    out
}

/// What the helper's window shows: tiles, and video decoded and stretched
/// into the part of the screen each picture says it covers.
struct Window {
    canvas: Vec<u8>,
    decoder: Option<openh264::decoder::Decoder>,
}
impl Window {
    fn new() -> Self {
        Self {
            canvas: vec![0; (W * H * 4) as usize],
            decoder: None,
        }
    }
    fn blit(&mut self, r: Rect, rgba: &[u8], stride: usize) {
        for y in 0..r.height as usize {
            let at = ((r.y as usize + y) * W as usize + r.x as usize) * 4;
            let n = r.width as usize * 4;
            self.canvas[at..at + n].copy_from_slice(&rgba[y * stride..][..n]);
        }
    }
    fn tiles(&mut self, frame: &Frame, rects: &Option<Vec<Rect>>) {
        let whole = [Rect {
            x: 0,
            y: 0,
            width: W,
            height: H,
        }];
        for r in rects.as_deref().unwrap_or(&whole) {
            let at = (r.y * W + r.x) as usize * 4;
            let rgba = frame.rgba[at..].to_vec();
            self.blit(*r, &rgba, W as usize * 4);
        }
    }
    fn video(&mut self, unit: &VideoUnit) {
        use openh264::formats::YUVSource;
        let area = unit.area.expect("a picture for part of the screen");
        if unit.fresh || self.decoder.is_none() {
            self.decoder = Some(openh264::decoder::Decoder::new().unwrap());
        }
        let yuv = self
            .decoder
            .as_mut()
            .unwrap()
            .decode(&unit.data)
            .unwrap()
            .expect("no picture held back");
        assert_eq!(
            yuv.dimensions(),
            (unit.width as usize, unit.height as usize)
        );
        let mut rgba = vec![0u8; (unit.width * unit.height * 4) as usize];
        yuv.write_rgba8(&mut rgba);
        let rgba = boundary_session::video::stretch(
            rgba,
            unit.width,
            unit.height,
            area.width,
            area.height,
        );
        self.blit(area, &rgba, area.width as usize * 4);
    }
    /// The mean difference per channel from `frame` within [`PART`].
    fn difference(&self, frame: &Frame) -> u64 {
        let mut sum = 0u64;
        for y in PART.y..PART.y + PART.height {
            let at = ((y * W + PART.x) * 4) as usize;
            let n = (PART.width * 4) as usize;
            sum += self.canvas[at..at + n]
                .iter()
                .zip(&frame.rgba[at..at + n])
                .map(|(a, b)| a.abs_diff(*b) as u64)
                .sum::<u64>();
        }
        sum / (PART.width * PART.height * 4) as u64
    }
}

/// Moves the part for a second and a half, drawing everything the helper
/// gets, and returns each picture of video with how far what the window
/// then showed in the part was from the nearest screen the host had shown.
async fn run(pair: &mut Pair, window: &mut Window) -> Vec<(VideoUnit, u64)> {
    for update in gather(&mut pair.helper, Duration::from_millis(500)).await {
        if let Update::Screen { frame, rects } = &update {
            window.tiles(frame, rects);
        }
    }
    pair.moving.store(true, Ordering::SeqCst);
    let mut seen = Vec::new();
    let end = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < end {
        for update in gather(&mut pair.helper, Duration::from_millis(100)).await {
            match &update {
                Update::Screen { frame, rects } => window.tiles(frame, rects),
                Update::Video(unit) => {
                    window.video(unit);
                    let step = pair.step.load(Ordering::SeqCst);
                    let best = (step.saturating_sub(60)..=step)
                        .map(|s| window.difference(&picture(s)))
                        .min()
                        .unwrap();
                    seen.push((unit.clone(), best));
                }
            }
        }
    }
    pair.moving.store(false, Ordering::SeqCst);
    seen
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pictures_for_part_of_the_screen_draw_its_pixels_there() {
    timeout(Duration::from_secs(90), async {
        // Whole size: pictures of the part alone, at its size.
        // Asked for, since a slow machine rightly halves them by itself.
        // SAFETY: the only test in this binary, and no session runs yet.
        unsafe { std::env::set_var("BOUNDARY_VIDEO_SCALE", "1") };
        let mut pair = connect().await;
        let mut window = Window::new();
        let seen = run(&mut pair, &mut window).await;
        assert!(seen.len() >= 5, "{} pictures of video", seen.len());
        for (unit, best) in &seen {
            assert_eq!(unit.area, Some(PART));
            assert_eq!((unit.width, unit.height), (PART.width, PART.height));
            assert!(*best < 8, "{best} from the nearest screen");
        }
        pair.helper.stop();
        pair.host.stop();

        // Made half the size on each side, as a host does when its encoder
        // or the link cannot keep up, and stretched back here.
        // SAFETY: the only test in this binary, and no session runs now.
        unsafe { std::env::set_var("BOUNDARY_VIDEO_SCALE", "2") };
        let mut pair = connect().await;
        let mut window = Window::new();
        let seen = run(&mut pair, &mut window).await;
        assert!(seen.len() >= 5, "{} pictures of video", seen.len());
        for (unit, best) in &seen {
            assert_eq!(unit.area, Some(PART));
            assert_eq!((unit.width, unit.height), (PART.width / 2, PART.height / 2));
            assert!(*best < 20, "{best} from the nearest screen");
        }
        pair.helper.stop();
        pair.host.stop();
    })
    .await
    .unwrap();
}
