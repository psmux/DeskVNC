use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::RenderImage;
use image::{Frame, ImageBuffer};
use remote_core::{
    credentials::CredentialRequest,
    events::{CursorShape, MacSessionEvent, ProtocolEvent, ScreenInfo, SshEvent},
    pins::PinScheme,
    ClientCommand, ConnectOptions, DecodedRect, ProtocolDriver, ProtocolKind, QualityPreset,
    SessionEvent, SessionHandle, SessionState,
};
use remote_input::{FrameFit, Input};
use remote_session::{credentials::CredentialPrompt, facts::SessionFacts};
use remote_terminal::{Frame as TerminalFrame, Terminal};
use remote_video_render::{DesktopUpdate, SoftwareDesktop};
use tokio::{runtime::Runtime, sync::watch};

use crate::frame_image::FrameImage;
use crate::metrics::{ConnectionSample, PaintMeter, PaintSample, WorkMeter};

// Apple Standard often pushes the strips of one capture as separate RFB
// updates a few milliseconds apart. Bound the wait from the first update.
const APPLE_PUSH_BATCH_WAIT: Duration = Duration::from_millis(4);
const VIDEO_REFRESH: Duration = Duration::from_micros(16_667);

#[derive(Clone)]
pub struct TrustPrompt {
    pub fingerprint: String,
    pub subject: String,
    pub digests: Option<(String, String)>,
    pub scheme: PinScheme,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum LocalCursor {
    #[default]
    Standard,
    Dot,
    Hidden,
}

impl LocalCursor {
    pub fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("dot") => Self::Dot,
            Some("off") => Self::Hidden,
            _ => Self::Standard,
        }
    }

    pub fn setting(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Dot => "dot",
            Self::Hidden => "off",
        }
    }
}

#[derive(Clone)]
pub struct Presentation {
    pub facts: SessionFacts,
    pub state_since: Instant,
    pub desktop_name: Option<String>,
    pub status: String,
    pub frame: Option<Arc<FrameImage>>,
    pub terminal: Option<Arc<TerminalFrame>>,
    pub screens: Arc<[ScreenInfo]>,
    pub apple_displays: Option<remote_core::AppleDisplayState>,
    pub apple_encoding: Option<remote_core::AppleEncodingPreference>,
    pub screen_mode: Option<remote_core::VncScreenMode>,
    pub cursor: Option<RemoteCursor>,
    pub cursor_position: Option<(u16, u16)>,
    pub boundary_route: Option<bool>,
    pub frame_ready: Option<Instant>,
    pub metrics: Option<ConnectionSample>,
    pub gamestream_decoder: Option<&'static str>,
    pub dxva_fallback: Option<Arc<str>>,
    #[cfg(target_os = "macos")]
    pub audio_playback: remote_audio::PlaybackStats,
    pub trust: Option<TrustPrompt>,
    pub credentials: Option<CredentialRequest>,
    pub credential_epoch: u64,
    pub mac_session: Option<MacSessionEvent>,
    pub closed: bool,
    pub connected: bool,
    pub retrying: bool,
    pub input_epoch: u64,
    pub input_ready: bool,
    pub credentials_accepted: bool,
    nla: bool,
}

impl Default for Presentation {
    fn default() -> Self {
        Self {
            facts: SessionFacts::default(),
            state_since: Instant::now(),
            desktop_name: None,
            status: "Connecting".into(),
            frame: None,
            terminal: None,
            screens: Arc::from([]),
            apple_displays: None,
            apple_encoding: None,
            screen_mode: None,
            cursor: None,
            cursor_position: None,
            boundary_route: None,
            frame_ready: None,
            metrics: None,
            dxva_fallback: None,
            gamestream_decoder: None,
            #[cfg(target_os = "macos")]
            audio_playback: Default::default(),
            trust: None,
            credentials: None,
            credential_epoch: 0,
            mac_session: None,
            closed: false,
            connected: false,
            retrying: false,
            input_epoch: 0,
            input_ready: false,
            credentials_accepted: false,
            nla: false,
        }
    }
}

impl Presentation {
    pub fn boundary_control(&self) -> bool {
        self.facts.control == Some(true)
    }

    pub fn clipboard(&self) -> Option<&Arc<str>> {
        self.facts
            .remote_clipboard
            .as_ref()
            .map(|clipboard| &clipboard.text)
    }
}

pub struct Viewer {
    pub name: String,
    pub presentation: Presentation,
    handle: SessionHandle,
    pub input: Input,
    pub view_only: bool,
    pub endpoint: (String, u16),
    pub profile_id: Option<String>,
    pub credential_prompt: CredentialPrompt,
    pub pending_credentials: Option<(Option<String>, zeroize::Zeroizing<String>)>,
    pub login_domain: Option<String>,
    pub show_stats: bool,
    pub quality: QualityPreset,
    pub always_refresh: bool,
    pub fit: FrameFit,
    pub zoom: f32,
    pub display: Option<u32>,
    pub pan_edges: bool,
    pub pan_pointer: Rc<Cell<Option<(f32, f32)>>>,
    pub apple_viewer_density: Option<f32>,
    pub show_remote_cursor: bool,
    pub local_cursor: LocalCursor,
    pub toolbar_collapsed: bool,
    pub toolbar_bottom: bool,
    pub toolbar_horizontal: f32,
    pub clipboard_echo: Option<Arc<str>>,
    pub clipboard_key: Option<String>,
    pub follow_window: bool,
    pub viewport_pixels: Rc<Cell<Option<(u16, u16)>>>,
    pub requested_size: Option<(u16, u16)>,
    pub gateway_endpoint: Option<(String, u16)>,
    pub paint_meter: Rc<RefCell<PaintMeter>>,
    pub paint_sample: Option<PaintSample>,
    pub terminal_layout: Option<watch::Sender<(u16, u16)>>,
    pub terminal_font: f32,
    pub ssh_user: Option<String>,
    terminal_scroll: tokio::sync::mpsc::Sender<i32>,
}

impl Viewer {
    pub fn start(
        runtime: &Runtime,
        window: &gpui::Window,
        driver: &dyn ProtocolDriver,
        id: u64,
        name: String,
        mut options: ConnectOptions,
        terminal_settings: Option<vnc_store::SshSettings>,
    ) -> anyhow::Result<(Self, watch::Receiver<Presentation>)> {
        let h264 = driver.kind() == remote_core::ProtocolKind::Vnc;
        let quality = options.quality;
        let gateway_endpoint = options
            .rdp_options()
            .and_then(|rdp| rdp.gateway.as_ref())
            .map(|gateway| (gateway.host.clone(), gateway.effective_port()));
        let requested_size = options.rdp_options().and_then(|rdp| rdp.window_size);
        let follow_window = options
            .rdp_options()
            .is_some_and(|options| options.resolution.follows_window());
        let view_only = options.view_only;
        let kind = driver.kind();
        #[cfg(any(target_os = "macos", windows))]
        let may_use_media = options
            .vnc_options()
            .is_some_and(|v| v.wants_apple_media() && options.connector.is_none());
        let apple_push = options
            .vnc_options()
            .is_some_and(|options| options.apple_update_mode == remote_core::AppleUpdateMode::Push);
        let login_domain = options
            .credentials
            .domain
            .clone()
            .or_else(|| options.rdp_options().and_then(|rdp| rdp.domain.clone()));
        let endpoint = (options.host.clone(), options.port);
        let clipboard_key = matches!(kind, ProtocolKind::Vnc | ProtocolKind::Rdp).then(|| {
            format!(
                "clipboard-sync-{}-{}-{}",
                kind,
                endpoint.1,
                vnc_store::normalize_address(&endpoint.0)
            )
        });
        let ssh_user = options.credentials.username.clone();
        let default_size = options
            .ssh_options()
            .map(|options| (options.rows, options.cols));
        let (layout, mut layout_updates) = watch::channel(default_size.unwrap_or((24, 80)));
        let mut terminal = default_size.map(|(rows, cols)| {
            Terminal::new(
                rows,
                cols,
                terminal_settings
                    .as_ref()
                    .map_or(10_000, |value| value.scrollback as usize),
            )
        });
        let terminal_font = terminal_settings
            .as_ref()
            .map_or(13., |value| f32::from(value.font_size.clamp(8, 32)));
        let (terminal_scroll, mut scroll_updates) = tokio::sync::mpsc::channel(16);
        let gamestream_audio =
            (kind == ProtocolKind::GameStream).then(remote_audio::playout::Playback::start);
        options.gamestream_audio_output = gamestream_audio
            .as_ref()
            .map(|output| output.sender.clone());
        #[cfg(target_os = "macos")]
        let audio = may_use_media.then(|| {
            let device = Arc::new(remote_audio::MacAudioOutput::default());
            options.audio_output = Some(device.clone());
            device
        });
        #[cfg(windows)]
        let mut hevc_worker = if kind == ProtocolKind::GameStream {
            window
                .windows_adapter_luid()
                .and_then(|luid| remote_video_windows::LiveDecoder::adapter_index(luid).ok())
                .and_then(|adapter| {
                    crate::windows_video::VideoWorker::gamestream(&mut options, adapter).ok()
                })
        } else {
            None
        };
        options.view_only = true;
        let (handle, mut events) = {
            let _runtime = runtime.enter();
            remote_session::start_session(driver, format!("gpui-{id}"), options)?
        };
        let presentation = Presentation {
            terminal: terminal.as_ref().map(|terminal| Arc::new(terminal.frame())),
            ..Presentation::default()
        };
        let initial_view = presentation.clone();
        let (sender, receiver) = watch::channel(presentation.clone());

        #[cfg(windows)]
        let gpu_adapter = if may_use_media {
            window.windows_adapter_luid()
        } else {
            None
        };
        #[cfg(not(windows))]
        let _ = window;
        let session = handle.clone();
        runtime.spawn(async move {
            let mut view = initial_view;
            let mut desktop = SoftwareDesktop::new(h264);
            let prefer_hardware = std::env::var_os("DESKVNC_GAMESTREAM_DECODER").is_none_or(|value|value!="software");
            let mut stream = remote_video_render::stream::StreamDecoder::new(prefer_hardware);
            #[cfg(windows)]
            let mut gpu = None;
            let mut pending = None;
            let mut work = WorkMeter::default();
            let mut sampled_at = Instant::now();
            let mut tick = 0u64;
            loop {
                let event = if pending.is_some() {
                    pending.take()
                } else {
                    tokio::select! {
                        _ = sender.closed() => {
                            session.shutdown();
                            return;
                        }
                        Ok(()) = layout_updates.changed(), if terminal.is_some() => {
                            let (rows, cols) = *layout_updates.borrow_and_update();
                            if let Some(terminal) = terminal.as_mut() {
                                let (rows, cols) = terminal.resize(rows, cols);
                                let _ = session.try_send(ClientCommand::ResizeTerminal { cols, rows });
                                view.terminal = Some(Arc::new(terminal.frame()));
                                sender.send_replace(view.clone());
                            }
                            continue;
                        }
                        Some(lines) = scroll_updates.recv(), if terminal.is_some() => {
                            if let Some(terminal) = terminal.as_mut() {
                                terminal.scroll(lines);
                                view.terminal = Some(Arc::new(terminal.frame()));
                                sender.send_replace(view.clone());
                            }
                            continue;
                        }
                        event = events.recv() => event,
                    }
                };
                let Some(event) = event else { break };
                #[cfg(target_os = "macos")]
                if let (Some(device), SessionEvent::Stats(_)) = (&audio, &event) {
                    view.audio_playback = device.stats();
                }
                #[cfg(windows)]
                match &event {
                    SessionEvent::Protocol(ProtocolEvent::VncScreenMode(remote_core::VncScreenMode::HighPerformance)) if gpu.is_none() => {
                        gpu = match gpu_adapter
                            .ok_or_else(|| anyhow::anyhow!("No DirectX compositor adapter"))
                            .and_then(crate::windows_video::VideoWorker::start)
                        {
                            Ok(worker) => Some(worker),
                            Err(error) => {
                                view.dxva_fallback = Some(format!("{error:#}").into());
                                None
                            }
                        };
                    }
                    SessionEvent::StateChanged(SessionState::Connecting) => gpu = None,
                    _ => {}
                }
                #[cfg(windows)]
                if let SessionEvent::Protocol(ProtocolEvent::GameStreamHevc { size, data }) = event {
                    if let Some(worker) = &mut hevc_worker {
                        if view.frame_ready.is_some_and(|ready| ready.elapsed() < VIDEO_REFRESH) {
                            pending = events.try_recv().ok();
                        }
                        let present = !matches!(&pending, Some(SessionEvent::Protocol(ProtocolEvent::GameStreamHevc { .. })));
                        let started = Instant::now();
                        let result = worker.hevc(size, data, present).await;
                        let elapsed = started.elapsed();
                        work.applied(matches!(result, Ok(Some(_))), elapsed, elapsed);
                        match result {
                            Ok(Some(frame)) => {
                                view.frame = Some(Arc::new(frame));
                                view.frame_ready = Some(Instant::now());
                                view.gamestream_decoder = Some("HEVC · D3D11 DXVA");
                                view.status = "Connected · HEVC · D3D11 DXVA".into();
                                work.snapshot(Duration::ZERO, 0);
                                sender.send_replace(view.clone());
                            }
                            Ok(None) => {}
                            Err(error) => {
                                hevc_worker = None;
                                view.status = format!("HEVC decoder failed ({error}). Switching to H.264");
                                sender.send_replace(view.clone());
                                let _ = session.send(ClientCommand::GameStreamFallbackToH264).await;
                            }
                        }
                    }
                    continue;
                }
                let high_performance = matches!(view.screen_mode, Some(remote_core::VncScreenMode::HighPerformance));
                let result = if let SessionEvent::FramebufferUpdate { rects, mut damage } = event {
                    if kind == ProtocolKind::GameStream {
                        if view.frame_ready.is_some_and(|ready| ready.elapsed() < VIDEO_REFRESH) {
                            pending = events.try_recv().ok();
                        }
                        let present = !matches!(&pending, Some(SessionEvent::FramebufferUpdate { .. }));
                        match decode_stream_frame(&mut stream, rects, present, &mut view, &mut work, &session) {
                            Ok(true) => { sender.send_replace(view.clone()); }
                            Ok(false) => {}
                            Err(error) => {
                                view.status = error.to_string();
                                view.closed = true;
                                session.shutdown();
                                break;
                            }
                        }
                        continue;
                    }
                    #[cfg(windows)]
                    let mut rects = rects;
                    #[cfg(windows)]
                    if let Some(worker) = &mut gpu {
                        let size = (desktop.framebuffer().width(), desktop.framebuffer().height());
                        if crate::windows_video::VideoWorker::supports(&rects, size) {
                            let started = Instant::now();
                            match worker.decode(&rects[0]).await {
                                Ok(Some(picture)) => {
                                    let elapsed = started.elapsed();
                                    work.applied(true, elapsed, elapsed);
                                    view.frame = Some(Arc::new(picture));
                                    view.frame_ready = Some(Instant::now());
                                    view.status = "Connected · H.264 decoded on GPU (DXVA)".into();
                                    sender.send_replace(view.clone());
                                    continue;
                                }
                                Ok(None) => {
                                    // Paint the startup IDR even on a desktop that then goes idle.
                                    // Keep feeding the same hardware decoder on subsequent inputs.
                                    let preview = matches!(rects[0].payload,
                                        remote_core::RectPayload::H264 { keyframe: true, reset, .. }
                                            if reset || view.frame.is_none());
                                    if !preview {
                                        let elapsed = started.elapsed();
                                        work.applied(false, elapsed, elapsed);
                                        continue;
                                    }
                                }
                                Err(error) => {
                                    view.dxva_fallback = Some(format!("{error:#}").into());
                                    gpu = None;
                                    if let remote_core::RectPayload::H264 { reset, keyframe, .. } = &mut rects[0].payload {
                                        *reset = true;
                                        if !*keyframe {
                                            let session = session.clone();
                                            tokio::spawn(async move { let _ = session.send(ClientCommand::Refresh).await; });
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Look ahead only within one refresh since our last publication.
                    // A queued replacement can reuse its predecessor as an H.264
                    // reference. An empty queue or control event never delays a picture.
                    if high_performance && view.frame_ready.is_some_and(|ready| ready.elapsed() < VIDEO_REFRESH)
                        && !matches!(&rects[..], [DecodedRect { payload: remote_core::RectPayload::H264 { reset: true, .. }, .. }]) {
                        pending = events.try_recv().ok();
                    }
                    let mut update = if let Some(SessionEvent::FramebufferUpdate { rects: next, .. }) = &pending {
                        let started = Instant::now();
                        let update = desktop.apply_before(&rects, next);
                        work.applied(update.changed, started.elapsed(), update.media_decode);
                        update
                    } else {
                        apply_measured(&mut desktop, &rects, &mut work)
                    };
                    let wait = if apple_push
                        && view.apple_encoding.is_some()
                        && view.frame.as_ref().is_some_and(|frame| {
                            damage.area() < usize::from(frame.width) * usize::from(frame.height)
                        })
                        && update.changed
                    {
                        APPLE_PUSH_BATCH_WAIT
                    } else {
                        Duration::ZERO
                    };
                    if !high_performance {
                        pending = remote_session::extend_frame_batch(
                            &mut events,
                            15,
                            wait,
                            |rects, next_damage| {
                                damage = damage.union(&next_damage);
                                let next = apply_measured(&mut desktop, rects, &mut work);
                                update.changed |= next.changed;
                                update.h264_painted |= next.h264_painted;
                                update.h264_disabled |= next.h264_disabled;
                            },
                        ).await;
                    }
                    if update.changed {
                        let started = Instant::now();
                        let (frame, copied) = FrameImage::from_framebuffer(desktop.framebuffer(), view.frame.as_deref(), damage, high_performance.then_some(rects.as_slice()));
                        view.frame = Some(Arc::new(frame));
                        let ready = Instant::now();
                        view.frame_ready = Some(ready);
                        work.snapshot(
                            ready.duration_since(started),
                            copied,
                        );
                    }
                    if update.h264_disabled && high_performance {
                        let session = session.clone();
                        tokio::spawn(async move {
                            let _ = session.send(ClientCommand::Apple(remote_core::AppleCommand::MediaDecoderUnavailable)).await;
                        });
                    } else if update.h264_disabled {
                        view.status = "H.264 unavailable. Using standard VNC encodings.".into();
                        let session = session.clone();
                        // The protocol can be blocked publishing updates while
                        // its command queue drains. Keep reading events here.
                        tokio::spawn(async move {
                            let _ = remote_session::recover_vnc_framebuffer(&session).await;
                        });
                    } else if view.input_ready {
                        if update.h264_painted {
                            view.status = "Connected · H.264 decoded on CPU".into();
                        } else if update.changed && view.status == "Waiting for the first frame" {
                            view.status = "Connected".into();
                        }
                    }
                    Ok(update.changed || update.h264_disabled)
                } else if let SessionEvent::Protocol(ProtocolEvent::Ssh(
                    SshEvent::Output(bytes) | SshEvent::ResetTerminal(bytes),
                )) = event
                {
                    if let Some(terminal) = terminal.as_mut() {
                        terminal.advance(&bytes);
                        for _ in 1..16 {
                            match events.try_recv() {
                                Ok(SessionEvent::Protocol(ProtocolEvent::Ssh(SshEvent::Output(bytes) | SshEvent::ResetTerminal(bytes)))) => {
                                    terminal.advance(&bytes);
                                }
                                Ok(event) => { pending = Some(event); break; }
                                Err(_) => break,
                            }
                        }
                        view.terminal = Some(Arc::new(terminal.frame()));
                    }
                    Ok(true)
                } else if let SessionEvent::Stats(wire) = event {
                    let now = Instant::now();
                    let elapsed = now.duration_since(std::mem::replace(&mut sampled_at, now));
                    tick += 1;
                    view.metrics = Some(ConnectionSample {
                        wire,
                        work: work.sample(elapsed),
                        playback: gamestream_audio.as_ref().map(remote_audio::playout::Playback::sample),
                        tick,
                    });
                    Ok(true)
                } else {
                    apply_event(event, kind, &mut desktop, &mut view)
                };
                let changed = match result {
                    Ok(changed) => changed,
                    Err(error) => {
                        view.status = error.to_string();
                        view.frame = None;
                        view.closed = true;
                        view.input_ready = false;
                        session.shutdown();
                        break;
                    }
                };
                if changed {
                    sender.send_replace(view.clone());
                }
            }
            if !view.closed {
                view.status = "Session ended".into();
            }
            view.closed = true;
            view.retrying = false;
            view.input_ready = false;
            view.trust = None;
            view.credentials = None;
            view.mac_session = None;
            sender.send_replace(view);
        });

        Ok((
            Self {
                name,
                presentation,
                input: Input::new(handle.clone()),
                handle,
                view_only,
                endpoint,
                profile_id: None,
                credential_prompt: CredentialPrompt::default(),
                pending_credentials: None,
                login_domain,
                show_stats: false,
                quality,
                always_refresh: false,
                fit: FrameFit::default(),
                zoom: 1.,
                display: None,
                pan_edges: false,
                pan_pointer: Rc::new(Cell::new(None)),
                apple_viewer_density: None,
                show_remote_cursor: true,
                local_cursor: LocalCursor::default(),
                toolbar_collapsed: false,
                toolbar_bottom: false,
                toolbar_horizontal: 0.5,
                clipboard_echo: None,
                clipboard_key,
                follow_window,
                viewport_pixels: Rc::new(Cell::new(None)),
                requested_size,
                gateway_endpoint,
                paint_meter: Rc::new(RefCell::new(PaintMeter::default())),
                paint_sample: None,
                terminal_layout: default_size.map(|_| layout),
                terminal_font,
                ssh_user,
                terminal_scroll,
            },
            receiver,
        ))
    }

    pub fn kind(&self) -> remote_core::ProtocolKind {
        self.handle.kind
    }

    pub fn machine_key(&self) -> vnc_store::MachineKey {
        vnc_store::MachineKey::new(
            self.kind(),
            self.profile_id.as_deref(),
            &self.endpoint.0,
            self.endpoint.1,
        )
    }

    pub fn command(&self, command: ClientCommand) -> anyhow::Result<()> {
        self.handle.try_send(command)?;
        Ok(())
    }

    pub fn remote_cursor(&self) -> Option<RemoteCursor> {
        self.show_remote_cursor
            .then(|| self.presentation.cursor.clone())
            .flatten()
    }

    pub fn active_display(&self) -> Option<u32> {
        match &self.presentation.apple_displays {
            Some(layout) if layout.can_select => layout.selected,
            _ => self.display,
        }
    }

    pub fn display_choices(&self) -> Vec<(u32, u16, u16)> {
        match self
            .presentation
            .apple_displays
            .as_ref()
            .filter(|layout| layout.can_select)
        {
            Some(layout) => layout
                .displays
                .iter()
                .map(|display| (display.id, display.backing.width, display.backing.height))
                .collect(),
            None => self
                .presentation
                .screens
                .iter()
                .map(|screen| (screen.id, screen.width, screen.height))
                .collect(),
        }
    }

    pub fn update_apple_density(&mut self, density: f32) -> anyhow::Result<()> {
        if self.presentation.apple_displays.is_some() && self.apple_viewer_density != Some(density)
        {
            self.command(ClientCommand::Apple(
                remote_core::AppleCommand::SetViewerDensity(density),
            ))?;
            self.apple_viewer_density = Some(density);
        }
        Ok(())
    }

    pub fn can_retry(&self) -> bool {
        let view = &self.presentation;
        if view.retrying {
            return true;
        }
        if !view.closed
            || self.kind() == ProtocolKind::Boundary && self.endpoint.0.starts_with("boundary-")
        {
            return false;
        }
        match &view.facts.state {
            SessionState::Disconnected {
                reason,
                can_retry,
                symbol,
            } => {
                *can_retry
                    || remote_session::credentials::is_auth_failure(reason, symbol.as_deref())
            }
            _ => true,
        }
    }

    pub fn set_quality(&mut self, quality: QualityPreset) -> anyhow::Result<()> {
        self.command(ClientCommand::SetQuality(quality))?;
        self.quality = quality;
        Ok(())
    }

    pub fn toggle_always_refresh(&mut self) -> anyhow::Result<()> {
        let enable = !self.always_refresh;
        self.command(ClientCommand::SetAlwaysRefresh(enable))?;
        self.always_refresh = enable;
        Ok(())
    }

    pub fn desktop_name(&self) -> &str {
        self.presentation
            .desktop_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.name)
    }

    pub fn can_enable_input(&self) -> bool {
        !self.view_only
            && self.presentation.input_ready
            && (self.kind() != ProtocolKind::Boundary || self.presentation.boundary_control())
            && (self.presentation.frame.is_some() || self.presentation.terminal.is_some())
            && self.presentation.credentials.is_none()
            && self.presentation.trust.is_none()
            && self.presentation.mac_session.is_none()
    }

    pub fn scroll_terminal(&self, lines: i32) {
        let _ = self.terminal_scroll.try_send(lines);
    }

    pub fn choose_mac_session(&mut self, share: bool) -> anyhow::Result<()> {
        let Some(MacSessionEvent::Choose {
            can_share,
            can_separate,
            ..
        }) = &self.presentation.mac_session
        else {
            return Ok(());
        };
        anyhow::ensure!(
            if share { *can_share } else { *can_separate },
            "The Mac did not offer this session"
        );
        self.handle
            .try_send(ClientCommand::ChooseMacSession { share })?;
        self.presentation.mac_session = None;
        self.presentation.status = "Connecting".into();
        Ok(())
    }

    pub fn provide_credentials(
        &mut self,
        username: Option<String>,
        password: &mut String,
    ) -> anyhow::Result<bool> {
        Ok(self
            .credential_prompt
            .submit(&self.handle, username, password)?)
    }

    pub fn trust(&self, prompt: &TrustPrompt, permanent: bool) -> anyhow::Result<()> {
        self.handle.try_send(ClientCommand::TrustCertificate {
            fingerprint: prompt.fingerprint.clone(),
            scheme: prompt.scheme,
            permanent,
        })?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct RemoteCursor {
    pub image: Arc<RenderImage>,
    pub hotspot: (u16, u16),
    pub size: (u16, u16),
}

impl RemoteCursor {
    fn new(shape: CursorShape) -> Option<Self> {
        let CursorShape {
            width,
            height,
            mut pixels,
            hotspot_x,
            hotspot_y,
        } = shape;
        if width == 0
            || height == 0
            || width > 512
            || height > 512
            || hotspot_x >= width
            || hotspot_y >= height
        {
            return None;
        }
        let len = usize::from(width) * usize::from(height) * 4;
        if pixels.len() != len {
            return None;
        }
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let buffer = ImageBuffer::from_raw(u32::from(width), u32::from(height), pixels)?;
        Some(Self {
            image: Arc::new(RenderImage::new([Frame::new(buffer)])),
            hotspot: (hotspot_x, hotspot_y),
            size: (width, height),
        })
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let _ = self.input.release();
        self.handle.shutdown();
    }
}

fn apply_event(
    event: SessionEvent,
    kind: ProtocolKind,
    desktop: &mut SoftwareDesktop,
    view: &mut Presentation,
) -> anyhow::Result<bool> {
    if let SessionEvent::DesktopResize { width, height } = &event {
        if kind != ProtocolKind::GameStream {
            desktop.resize(*width, *height)?;
        }
    }
    let had_boundary_control = view.boundary_control();
    let now = Instant::now();
    view.facts.observe(kind, &event, now);
    match event {
        SessionEvent::DesktopResize { .. } => {
            view.frame = None;
            if view.input_ready {
                view.status = "Waiting for the first frame".into();
            }
            view.input_epoch = view.input_epoch.wrapping_add(1);
        }
        SessionEvent::ScreenLayout { screens } => view.screens = screens.into(),
        SessionEvent::Protocol(ProtocolEvent::AppleDisplays(layout)) => {
            if view
                .apple_displays
                .as_ref()
                .is_some_and(|previous| previous.selected != layout.selected)
            {
                desktop.reset_connection();
                if let Some((width, height)) = view.facts.size {
                    desktop.resize(width, height)?;
                }
                view.frame = None;
                view.input_epoch = view.input_epoch.wrapping_add(1);
            }
            view.apple_displays = Some(layout);
        }
        SessionEvent::Protocol(ProtocolEvent::AppleEncoding(mode)) => {
            view.apple_encoding = Some(mode)
        }
        SessionEvent::Protocol(ProtocolEvent::GameStreamPairingPin(pin)) => {
            view.status = format!("Enter {} in Sunshine’s PIN page", pin.0);
        }
        SessionEvent::Protocol(ProtocolEvent::VncScreenMode(mode)) => view.screen_mode = Some(mode),
        SessionEvent::DesktopName(name) => view.desktop_name = Some(name),
        SessionEvent::CursorUpdate(shape) => view.cursor = RemoteCursor::new(shape),
        SessionEvent::CursorPosition { x, y } => view.cursor_position = Some((x, y)),
        SessionEvent::StateChanged(state) => {
            view.state_since = now;
            view.trust = None;
            view.credentials = None;
            view.mac_session = None;
            view.input_ready = matches!(&state, SessionState::Connected);
            view.retrying = matches!(&state, SessionState::Reconnecting { .. });
            view.status = match state {
                SessionState::Idle => "Idle".into(),
                SessionState::Resolving => "Resolving".into(),
                SessionState::Connecting => {
                    // Immediate media retries also start a fresh decoder epoch.
                    if view.screen_mode.is_some() || kind == ProtocolKind::GameStream {
                        view.gamestream_decoder = None;
                        *desktop = SoftwareDesktop::new(true);
                        view.frame = None;
                        view.frame_ready = None;
                        view.metrics = None;
                    }
                    view.credentials_accepted = false;
                    view.nla = false;
                    view.screens = Arc::from([]);
                    view.apple_displays = None;
                    view.apple_encoding = None;
                    view.screen_mode = None;
                    view.dxva_fallback = None;
                    view.cursor = None;
                    view.cursor_position = None;
                    view.boundary_route = None;
                    "Connecting".into()
                }
                SessionState::Authenticating { method } => {
                    view.nla = method.starts_with("nla");
                    view.credentials_accepted = false;
                    "Authenticating".into()
                }
                SessionState::Negotiating => {
                    view.credentials_accepted = kind == ProtocolKind::Vnc;
                    "Negotiating".into()
                }
                SessionState::Connected => {
                    view.credentials_accepted |= match kind {
                        ProtocolKind::Rdp => view.nla,
                        ProtocolKind::Vnc | ProtocolKind::Ssh => true,
                        _ => false,
                    };
                    view.connected = true;
                    view.input_epoch = view.input_epoch.wrapping_add(1);
                    if view.terminal.is_some() {
                        "Connected".into()
                    } else {
                        "Waiting for the first frame".into()
                    }
                }
                SessionState::Reconnecting {
                    reason,
                    next_retry_ms,
                    ..
                } => {
                    // Automatic reconnect is for a session that was already
                    // established. Surface an initial failure for correction.
                    anyhow::ensure!(view.connected, "{reason}");
                    desktop.reset_connection();
                    view.apple_displays = None;
                    view.apple_encoding = None;
                    view.screen_mode = None;
                    view.dxva_fallback = None;
                    view.metrics = None;
                    format!("{reason}. Retrying in {} s", next_retry_ms.div_ceil(1000))
                }
                SessionState::Disconnected { reason, .. } => {
                    view.closed = true;
                    reason
                }
            };
        }
        SessionEvent::CertificatePrompt {
            fingerprint,
            subject,
            scheme,
            is_change,
            certificate,
        } => {
            anyhow::ensure!(
                !is_change,
                "The server key changed. Verify the new key before forgetting the saved identity in the library."
            );
            view.status = "Verify the server fingerprint before connecting".into();
            view.trust = Some(TrustPrompt {
                fingerprint,
                subject,
                digests: certificate.map(|data| (data.thumbprint, data.sha256)),
                scheme,
            });
        }
        SessionEvent::ClipboardText(_)
        | SessionEvent::Protocol(ProtocolEvent::BoundaryClipboard { .. }) => {}
        SessionEvent::Protocol(ProtocolEvent::Ssh(SshEvent::Notice(message))) => {
            view.status = message
        }
        SessionEvent::Protocol(ProtocolEvent::Boundary { .. }) => {
            if had_boundary_control != view.boundary_control() {
                view.input_epoch = view.input_epoch.wrapping_add(1);
            }
        }
        SessionEvent::Protocol(ProtocolEvent::BoundaryInput { trouble }) => {
            view.status = trouble.unwrap_or_else(|| "Connected".to_owned());
        }
        SessionEvent::Protocol(ProtocolEvent::BoundaryRoute { direct, .. }) => {
            view.boundary_route = Some(direct);
        }
        SessionEvent::Protocol(ProtocolEvent::Ssh(SshEvent::Attached {
            resumed: true, ..
        })) => {
            view.status = "Reattached to the remote terminal".into();
        }
        SessionEvent::CredentialsRequired(request) => {
            view.credentials_accepted = false;
            view.status = "Credentials required".into();
            view.credential_epoch = view.credential_epoch.wrapping_add(1);
            view.credentials = Some(request);
        }
        SessionEvent::Protocol(ProtocolEvent::Rdp(remote_core::events::RdpEvent::LogonInfo {
            ..
        })) => view.credentials_accepted = true,
        SessionEvent::Protocol(ProtocolEvent::MacSession(event)) => match event {
            MacSessionEvent::Choose { .. } => {
                view.status = "Choose a macOS screen sharing session".into();
                view.mac_session = Some(event);
            }
            MacSessionEvent::Waiting { .. } => {
                view.status = "Waiting for permission to share".into();
                view.mac_session = Some(event);
            }
            MacSessionEvent::Granted => {
                view.status = "Connecting".into();
                view.mac_session = None;
            }
            _ => return Ok(false),
        },
        SessionEvent::Error(message) => {
            view.credentials = None;
            view.status = message;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn apply_measured(
    desktop: &mut SoftwareDesktop,
    rects: &[remote_core::DecodedRect],
    work: &mut WorkMeter,
) -> DesktopUpdate {
    let started = Instant::now();
    let update = desktop.apply(rects);
    work.applied(update.changed, started.elapsed(), update.media_decode);
    update
}

fn decode_stream_frame(
    decoder: &mut remote_video_render::stream::StreamDecoder,
    rects: Vec<remote_core::DecodedRect>,
    present: bool,
    view: &mut Presentation,
    work: &mut WorkMeter,
    session: &remote_core::SessionHandle,
) -> anyhow::Result<bool> {
    use remote_video_render::stream::StreamFrame;
    let mut changed = false;
    for frame in rects {
        let size = (frame.rect.width, frame.rect.height);
        anyhow::ensure!(
            frame.rect.x == 0 && frame.rect.y == 0 && Some(size) == view.facts.size,
            "Unexpected GameStream picture size"
        );
        let remote_core::RectPayload::H264 { data, .. } = frame.payload else {
            anyhow::bail!("Unexpected GameStream frame format");
        };
        let started = Instant::now();
        let picture = match decoder.decode_frame(&data, size, present) {
            Ok(StreamFrame::Reference) => {
                let elapsed = started.elapsed();
                work.applied(false, elapsed, elapsed);
                continue;
            }
            Ok(StreamFrame::Picture(picture)) => Some(picture),
            Ok(StreamFrame::AwaitingPicture) => None,
            Err(_) => {
                // A missing reference affects later P pictures too. Wait for
                // the independent picture requested on the control channel.
                decoder.await_keyframe();
                view.status = "Waiting for a GameStream keyframe".into();
                changed = true;
                None
            }
        };
        if let Some(picture) = picture {
            changed = true;
            let (backend, copied) = match &picture {
                #[cfg(target_os = "macos")]
                remote_video_render::stream::Picture::Surface(_) => ("H.264 · VideoToolbox", 0),
                remote_video_render::stream::Picture::Rgba(rgba) => {
                    ("H.264 · OpenH264 CPU", rgba.len())
                }
            };
            let decoded = Instant::now();
            view.frame = Some(Arc::new(FrameImage::from_picture(size.0, size.1, picture)));
            view.frame_ready = Some(Instant::now());
            view.gamestream_decoder = Some(backend);
            view.status = format!("Connected · {backend}");
            work.snapshot(decoded.elapsed(), copied);
            work.applied(
                true,
                decoded.duration_since(started),
                decoded.duration_since(started),
            );
        } else {
            let _ = session.try_send(remote_core::ClientCommand::Refresh);
        }
    }
    Ok(changed)
}
