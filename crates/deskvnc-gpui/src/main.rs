#![forbid(unsafe_code)]

mod demo;
mod frame_image;
mod gamestream_capture;
mod gamestream_keys;
#[cfg(windows)]
mod h264_player;
mod icons;
mod library;
mod metrics;
mod ssh_host_keys;
mod ssh_tunnel;
mod viewer;
#[cfg(windows)]
mod windows_video;

use anyhow::{Context as _, Result};
use desktop_instance::{Instance, Launch, LaunchMode};
use gpui::{
    px, size, App, AppContext, Application, Bounds, WindowBounds, WindowHandle, WindowOptions,
};
use remote_core::ProtocolDriver;
use remote_session::DriverRegistry;
use std::sync::Arc;
use std::time::Duration;
use vnc_store::Store;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let command = args.next();
    if command.as_deref() == Some("--gamestream-capture") {
        let host = args
            .next()
            .context("Usage: --gamestream-capture HOST PORT OUTPUT.png [720p|1080p]")?;
        let port = args.next().context("Missing GameStream port")?.parse()?;
        let output = args.next().context("Missing output PNG path")?;
        use remote_core::options::GameStreamResolution;
        let mode = match args.next().as_deref() {
            None | Some("720p") => GameStreamResolution::Hd,
            Some("1080p") => GameStreamResolution::FullHd,
            _ => anyhow::bail!("Expected 720p or 1080p"),
        };
        anyhow::ensure!(args.next().is_none(), "Unexpected capture argument");
        return tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?
            .block_on(gamestream_capture::capture(
                &host,
                port,
                std::path::Path::new(&output),
                mode,
            ));
    }
    if command.as_deref() == Some("--gamestream-probe") {
        let host = args
            .next()
            .context("Usage: deskvnc-gpui --gamestream-probe HOST [PORT]")?;
        let port = args
            .next()
            .map(|value| value.parse::<u16>())
            .transpose()?
            .unwrap_or(47989);
        anyhow::ensure!(
            args.next().is_none(),
            "Unexpected GameStream probe argument"
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let info = runtime.block_on(gamestream_core::probe_host(&host, port))?;
        println!(
            "{} · HTTPS {} · H.264 {} · HEVC {} · busy {}",
            info.name,
            info.https_port,
            info.codecs & 1 != 0,
            info.codecs & 0x100 != 0,
            info.busy
        );
        return Ok(());
    }
    #[cfg(windows)]
    if h264_player::requested() {
        return h264_player::run();
    }

    let background = std::env::args_os()
        .nth(1)
        .is_some_and(|argument| argument == boundary_provision::autostart::BACKGROUND);
    let demo = if background {
        None
    } else {
        demo::Demo::from_args()?
    };
    let (store, instance) = match &demo {
        Some(demo) => (Store::open(Some(demo.data_dir.join("DeskVNC Demo")))?, None),
        None => {
            let native =
                directories::ProjectDirs::from("com", "deskvncviewer", "DeskVNCViewer GPUI")
                    .context("No application data directory")?;
            let mode = if background {
                LaunchMode::Background
            } else {
                LaunchMode::Foreground
            };
            let Launch::Primary(instance) = Instance::claim(native.data_dir(), mode)
                .context("Could not check for a running DeskVNCViewer")?
            else {
                return Ok(());
            };
            let platform = directories::BaseDirs::new().context("No application data directory")?;
            (
                Store::open_desktop(
                    native.data_dir().to_path_buf(),
                    platform.data_dir().join("com.deskvncviewer.desktop"),
                )?,
                Some(instance),
            )
        }
    };
    if let Some(demo) = &demo {
        demo.seed(&store)?;
    }
    let hosts = store.list_hosts()?;
    let catalog = library::Catalog::load(&store)?;
    let screen = demo.as_ref().map(|demo| demo.screen);
    let driver: Arc<dyn ProtocolDriver> = if matches!(screen, Some(mode) if !matches!(mode, demo::DemoScreen::Loopback(_)))
    {
        Arc::new(demo::DemoDriver {
            authentication: screen == Some(demo::DemoScreen::Authentication),
        })
    } else {
        Arc::new(vnc_core::VncDriver)
    };
    let rdp: Arc<dyn ProtocolDriver> = Arc::new(rdp_core::RdpDriver);
    let ssh_keys = ssh_host_keys::Keys::load(&store)?;
    let ssh: Arc<dyn ProtocolDriver> = Arc::new(ssh_core::SshDriver::new(ssh_keys.pins.clone()));
    let boundary = Arc::new(boundary_driver::BoundaryDriver::manual_viewer());
    if let Ok(identity) = boundary_session::unattended::load_or_create_key(
        &store.data_dir().join("boundary-helper.key"),
    ) {
        boundary.set_identity(identity);
    }
    boundary.set_direct_book(&store.data_dir().join("boundary-direct.json"));
    boundary.set_never_relay(store.get_setting("boundary_never_relay")?.as_deref() == Some("true"));
    let (paired, paired_updates) = tokio::sync::mpsc::channel(16);
    boundary.on_paired(Arc::new(move |machine, name| {
        let _ = paired.try_send((machine, name));
    }));
    let boundary_viewer: Arc<dyn ProtocolDriver> = boundary.clone();
    let drivers = DriverRegistry::new([
        driver,
        rdp,
        ssh,
        boundary_viewer,
        Arc::new(gamestream_core::GameStreamDriver::new(Arc::new(
            gamestream_keys::Keys::new(store.data_dir()),
        ))),
    ]);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let capture = demo.as_ref().is_some_and(|demo| demo.capture);
    let app = Application::new().with_assets(icons::Icons);
    #[cfg(target_os = "macos")]
    if demo.is_none() {
        app.on_reopen(|app| activate_viewer(None, app));
    }
    app.run(move |cx: &mut App| {
        cx.set_global(ssh_keys);
        cx.set_global(library::ClipboardPolicies::default());
        cx.set_global(library::Theme::default());
        cx.set_global(library::Boundary(boundary));
        #[cfg(target_os = "macos")]
        library::Library::install_native_menu(cx);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1240.), px(800.)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                show: !capture && !(cfg!(windows) && background),
                focus: !capture && !background,
                window_min_size: Some(size(px(760.), px(510.))),
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title(if capture {
                    "DeskVNCViewer visual check"
                } else {
                    "DeskVNCViewer"
                });
                cx.new(|cx| library::Library::new(runtime, store, hosts, catalog, drivers, cx))
            },
        );
        match result {
            Ok(handle) => {
                if let Err(error) = handle.update(cx, |view, window, cx| {
                    view.observe_input_focus(window, cx);
                    if let Some(screen) = screen {
                        view.show_demo(screen, window, cx);
                    } else {
                        view.start_desktop(window, cx);
                        view.observe_boundary_pairings(paired_updates, cx);
                    }
                }) {
                    eprintln!("Opening viewer failed: {error}");
                    cx.quit();
                    return;
                }
                if let Some(instance) = instance {
                    watch_launch_requests(instance, handle, cx);
                }
                if background {
                    let _ = handle.update(cx, |_, window, _| show_minimized(window));
                } else if !capture {
                    cx.activate(true);
                }
            }
            Err(error) => {
                eprintln!("Opening DeskVNCViewer failed: {error}");
                cx.quit();
            }
        }
    });
    Ok(())
}

fn show_minimized(window: &gpui::Window) {
    #[cfg(windows)]
    if let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) {
        desktop_instance::show_minimized(handle);
    }
    #[cfg(not(windows))]
    window.minimize_window();
}

fn watch_launch_requests(
    instance: Instance,
    main_window: WindowHandle<library::Library>,
    cx: &App,
) {
    let instance = Arc::new(instance);
    cx.spawn(async move |cx| {
        let background = cx.background_executor().clone();
        loop {
            background.timer(Duration::from_millis(200)).await;
            let instance = Arc::clone(&instance);
            if !matches!(
                background
                    .spawn(async move { instance.take_activation() })
                    .await,
                Ok(true)
            ) {
                continue;
            }
            if cx
                .update(|app| activate_viewer(Some(main_window), app))
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}

fn activate_viewer(main_window: Option<WindowHandle<library::Library>>, app: &mut App) {
    #[cfg(target_os = "macos")]
    app.activate(true);
    if main_window.is_some_and(|handle| {
        handle
            .update(app, |_, window, _| activate_existing_window(window))
            .is_ok()
    }) {
        return;
    }
    if let Some(window) = app
        .active_window()
        .or_else(|| app.windows().into_iter().next())
    {
        let _ = window.update(app, |_, window, _| activate_existing_window(window));
    }
}

fn activate_existing_window(window: &gpui::Window) {
    #[cfg(windows)]
    if let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) {
        desktop_instance::activate_window(handle);
    }
    #[cfg(not(windows))]
    window.activate_window();
}
