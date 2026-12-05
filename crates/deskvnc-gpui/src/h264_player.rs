use std::{cell::Cell, fs::File, io::Read, rc::Rc, time::Duration};

use anyhow::{ensure, Context as _, Result};
use gpui::{
    canvas, div, prelude::*, px, rgb, size, App, AppContext, Application, Bounds, Context, Pixels,
    Window, WindowBounds, WindowOptions,
};
use raw_window_handle::HasWindowHandle;
use remote_video_windows::{Playback, PlaybackStatus, VideoPane, MAX_RECORDING_BYTES};

pub fn requested() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--play-h264")
}

pub fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(2);
    let path = args
        .next()
        .context("Usage: deskvnc-gpui --play-h264 FILE.mp4 [--adapter INDEX] [--capture]")?;
    let mut capture = false;
    let mut adapter = None;
    while let Some(flag) = args.next() {
        if flag == "--capture" && !capture {
            capture = true;
        } else if flag == "--adapter" && adapter.is_none() {
            adapter = Some(
                args.next()
                    .context("Expected a DXGI adapter index")?
                    .to_string_lossy()
                    .parse::<u32>()?,
            );
        } else {
            anyhow::bail!("Expected --adapter INDEX or --capture");
        }
    }
    let adapter = adapter.unwrap_or(0);
    let file = File::open(path)?;
    ensure!(file.metadata()?.is_file(), "Expected an ordinary MP4 file");
    let mut recording = Vec::new();
    file.take((MAX_RECORDING_BYTES + 1) as u64)
        .read_to_end(&mut recording)?;
    ensure!(
        !recording.is_empty() && recording.len() <= MAX_RECORDING_BYTES,
        "Invalid H.264 recording size"
    );

    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1120.), px(720.)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                show: !capture,
                focus: !capture,
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title("DeskVNC H.264 playback");
                let player = Player::new(window, recording, adapter).unwrap_or_else(Player::failed);
                cx.new(|_| player)
            },
        );
        match opened {
            Ok(handle) => {
                if let Err(error) =
                    handle.update(cx, |player, window, cx| player.observe(window, cx))
                {
                    eprintln!("Opening playback pane failed: {error}");
                    cx.quit();
                }
                if !capture {
                    cx.activate(true);
                }
            }
            Err(error) => {
                eprintln!("Opening playback window failed: {error}");
                cx.quit();
            }
        }
    });
    Ok(())
}

#[derive(Default)]
struct Player {
    playback: Option<Playback>,
    pane: Option<Rc<VideoPane>>,
    placement: Rc<Cell<Option<[i32; 4]>>>,
    picture: Option<(u32, u32)>,
    message: String,
    closing: bool,
}

impl Player {
    fn new(window: &Window, recording: Vec<u8>, adapter: u32) -> Result<Self> {
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|error| anyhow::anyhow!("Could not borrow the window handle: {error}"))?;
        let pane = VideoPane::new(handle)?;
        let playback = pane.play(recording, adapter)?;
        Ok(Self {
            pane: Some(Rc::new(pane)),
            playback: Some(playback),
            message: "Opening H.264 decoder".into(),
            ..Default::default()
        })
    }

    fn failed(error: anyhow::Error) -> Self {
        eprintln!("{error:#}");
        Self {
            message: format!("{error:#}"),
            ..Default::default()
        }
    }

    fn observe(&self, window: &Window, cx: &Context<Self>) {
        if self.playback.is_none() {
            return;
        }
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, app| {
            weak.update(app, |view, cx| view.request_close(window, cx))
                .unwrap_or(true)
        });
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |entity, async_cx| loop {
            executor.timer(Duration::from_millis(32)).await;
            let update =
                async_cx.update(|_, app| entity.update(app, |view, cx| view.update_status(cx)));
            if !matches!(update, Ok(Ok(true))) {
                break;
            }
        })
        .detach();
    }

    fn request_close(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(playback) = &self.playback else {
            return true;
        };
        if playback.is_stopped() {
            return true;
        }
        if !self.closing {
            self.closing = true;
            playback.request_stop();
            self.message = "Stopping playback".into();
            cx.notify();
            let executor = cx.background_executor().clone();
            // Present may need the HWND's message pump. Wait asynchronously
            // and keep both the pane and the parent HWND alive until it exits.
            cx.spawn_in(window, async move |entity, async_cx| loop {
                executor.timer(Duration::from_millis(32)).await;
                let update = async_cx.update(|window, app| {
                    entity.update(app, |view, _| {
                        let stopped = view.playback.as_ref().is_none_or(Playback::is_stopped);
                        if stopped {
                            window.remove_window();
                        }
                        stopped
                    })
                });
                if !matches!(update, Ok(Ok(false))) {
                    break;
                }
            })
            .detach();
        }
        false
    }

    fn update_status(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(playback) = &self.playback else {
            return false;
        };
        let mut keep_polling = true;
        for status in playback.status() {
            match status {
                PlaybackStatus::Ready { size, adapter } => {
                    self.picture = Some(size);
                    self.message = format!("{}\u{00d7}{}  \u{00b7}  {}", size.0, size.1, adapter);
                }
                PlaybackStatus::Finished { submitted } => {
                    self.message
                        .push_str(&format!("  \u{00b7}  {submitted} submitted"));
                    println!("DXGI submitted {submitted} frames");
                    keep_polling = false;
                }
                PlaybackStatus::Failed(error) => {
                    eprintln!("{error}");
                    self.picture = None;
                    self.message = error;
                    keep_polling = false;
                }
            }
            cx.notify();
        }
        keep_polling
    }
}

impl Render for Player {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let pane = self.pane.clone();
        let placement = self.placement.clone();
        let picture = self.picture;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x090b0f))
            .text_color(rgb(0xe7ebf1))
            .child(
                div()
                    .h(px(42.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .bg(rgb(0x191d24))
                    .text_size(px(13.))
                    .child("H.264 / DXGI")
                    .child(div().text_color(rgb(0x919cab)).child(self.message.clone())),
            )
            .child(
                canvas(
                    move |bounds, window, _| {
                        let Some(pane) = pane else { return };
                        let rect = picture.map_or([0; 4], |picture| {
                            pane_bounds(bounds, picture, window.scale_factor())
                        });
                        if placement.get() != Some(rect) {
                            let [x, y, w, h] = rect;
                            if pane.place(x, y, w, h).is_ok() {
                                placement.set(Some(rect));
                            }
                        }
                    },
                    |_, _, _, _| {},
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
    }
}

fn pane_bounds(bounds: Bounds<Pixels>, picture: (u32, u32), device_scale: f32) -> [i32; 4] {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let scale = (w / picture.0 as f32).min(h / picture.1 as f32);
    let width = picture.0 as f32 * scale;
    let height = picture.1 as f32 * scale;
    [
        f32::from(bounds.origin.x) + (w - width) / 2.,
        f32::from(bounds.origin.y) + (h - height) / 2.,
        width,
        height,
    ]
    .map(|value| (value * device_scale).round() as i32)
}
