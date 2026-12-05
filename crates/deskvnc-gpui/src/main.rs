#![forbid(unsafe_code)]

mod demo;
#[cfg(windows)]
mod h264_player;
mod icons;
mod library;
mod metrics;
mod ssh_host_keys;
mod ssh_tunnel;
mod viewer;

use anyhow::{Context as _, Result};
use gpui::{px, size, App, AppContext, Application, Bounds, WindowBounds, WindowOptions};
use remote_core::ProtocolDriver;
use remote_session::DriverRegistry;
use std::sync::Arc;
use vnc_store::Store;

fn main() -> Result<()> {
    #[cfg(windows)]
    if h264_player::requested() {
        return h264_player::run();
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let demo = demo::Demo::from_args()?;
    let data_dir = || -> Result<_> {
        Ok(
            directories::ProjectDirs::from("com", "deskvncviewer", "DeskVNCViewer GPUI")
                .context("No application data directory")?
                .data_dir()
                .to_path_buf(),
        )
    };
    let store = Store::open(Some(match &demo {
        Some(demo) => demo.data_dir.join("DeskVNC Demo"),
        None => data_dir()?,
    }))?;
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
    let drivers = DriverRegistry::new([driver, rdp, ssh, boundary_viewer]);

    let capture = demo.as_ref().is_some_and(|demo| demo.capture);
    Application::new()
        .with_assets(icons::Icons)
        .run(move |cx: &mut App| {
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
                    show: !capture,
                    focus: !capture,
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
                    }
                    if !capture {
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
