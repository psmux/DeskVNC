use gpui::{
    px, size, AppContext, Bounds, Context, Window, WindowBounds, WindowHandle, WindowOptions,
};
use remote_core::ConnectOptions;
use vnc_store::{normalize_address, MachineKey};

use super::{app_menu::Command, tabs::Origin, Library};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum WindowMode {
    #[default]
    Tabs,
    Windows,
}

impl WindowMode {
    pub(super) const KEY: &str = "gpui-session-window-mode";

    pub fn from_setting(value: Option<&str>) -> Self {
        if value == Some("windows") {
            Self::Windows
        } else {
            Self::Tabs
        }
    }

    fn setting(self) -> &'static str {
        match self {
            Self::Tabs => "tabs",
            Self::Windows => "windows",
        }
    }
}

#[derive(Default)]
pub(super) struct SessionWindows {
    open: Vec<SessionWindow>,
    pub library: Option<WindowHandle<Library>>,
    pub(super) apple_displays: Vec<(
        super::tabs::Id,
        u32,
        WindowHandle<super::apple_display_window::DisplayWindow>,
    )>,
}

struct SessionWindow {
    handle: WindowHandle<Library>,
    opening_machine: MachineKey,
}

impl Library {
    pub(super) fn host_has_live_session(
        &self,
        host: &vnc_store::HostProfile,
        cx: &Context<Self>,
    ) -> bool {
        let Some(kind) = host.protocol_kind() else {
            return false;
        };
        let normalized = normalize_address(&host.address);
        let live = |viewer: &crate::viewer::Viewer| {
            viewer.presentation.input_ready
                && viewer.kind() == kind
                && viewer.endpoint.1 == host.port
                && normalize_address(&viewer.endpoint.0) == normalized
        };
        self.tabs.sessions.values().any(|slot| live(&slot.viewer))
            || self.session_windows.open.iter().any(|entry| {
                entry
                    .handle
                    .read(cx)
                    .ok()
                    .and_then(Self::viewer)
                    .is_some_and(live)
            })
    }

    pub(super) fn live_frame(
        &self,
        host: &vnc_store::HostProfile,
        cx: &Context<Self>,
    ) -> Option<std::sync::Arc<gpui::RenderImage>> {
        let frame = |viewer: &crate::viewer::Viewer| {
            (host.protocol_kind() == Some(viewer.kind())
                && viewer.presentation.input_ready
                && viewer.endpoint.1 == host.port
                && viewer.endpoint.0.eq_ignore_ascii_case(&host.address))
            .then_some(viewer.presentation.frame.as_ref())
            .flatten()
            .and_then(|frame| match frame.tiles.as_slice() {
                [tile] => Some(tile.image.clone()),
                _ => None,
            })
        };
        self.tabs
            .sessions
            .values()
            .find_map(|slot| frame(&slot.viewer))
            .or_else(|| {
                self.session_windows
                    .open
                    .iter()
                    .rev()
                    .find_map(|entry| entry.handle.read(cx).ok()?.viewer().and_then(frame))
            })
    }

    pub(super) fn update_library_preview(
        &self,
        previous: Option<std::sync::Arc<crate::frame_image::FrameImage>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(library) = self.session_windows.library {
            let _ = library.update(cx, |library, window, cx| {
                if let Some(image) = previous {
                    image.drop_images(window);
                }
                if library.catalog.live_previews && library.tabs.active().is_none() {
                    cx.notify();
                }
            });
        }
    }

    pub(super) fn set_window_mode(&mut self, mode: WindowMode, cx: &mut Context<Self>) {
        let result = self.store.set_setting(WindowMode::KEY, mode.setting());
        if result.is_ok() {
            self.window_mode = mode;
        }
        self.set_result(result.map_err(Into::into), cx);
    }

    pub(super) fn reuse_session_window(
        &mut self,
        machine: &MachineKey,
        cx: &mut Context<Self>,
    ) -> bool {
        self.session_windows
            .open
            .retain(|entry| entry.handle.read(cx).is_ok());
        for entry in self.session_windows.open.iter().rev() {
            if let Ok(true) = entry.handle.update(cx, |view, window, _| {
                let live_viewer = view.viewer().filter(|viewer| !viewer.presentation.closed);
                let matches = if let Some(viewer) = live_viewer {
                    viewer.machine_key() == *machine
                } else {
                    entry.opening_machine == *machine
                        && (view.ssh_check.is_some() || view.ssh_trust.is_some())
                };
                if matches {
                    crate::activate_existing_window(window);
                }
                matches
            }) {
                return true;
            }
        }
        false
    }

    pub(super) fn open_session_window(
        &mut self,
        name: String,
        options: ConnectOptions,
        origin: Origin,
        opening_machine: MachineKey,
        parent: &Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let library = parent
            .window_handle()
            .downcast::<Self>()
            .expect("library window");
        let bounds = Bounds::centered(
            parent.display(cx).map(|display| display.id()),
            size(px(1240.), px(800.)),
            cx,
        );
        let runtime = self.runtime.clone();
        let store = self.store.clone();
        let credentials = self.credential_store.clone();
        let drivers = self.drivers.clone();
        let catalog = super::Catalog::load(&store)?;
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(420.), px(300.))),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title(&name);
                cx.new(move |cx| {
                    let mut view = Self::with_resources(
                        runtime,
                        store,
                        credentials,
                        Vec::new(),
                        catalog,
                        drivers,
                        cx,
                    );
                    view.session_windows.library = Some(library);
                    view.observe_input_focus(window, cx);
                    cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                        .detach();
                    cx.on_release(move |view: &mut Self, app| {
                        let previous = view
                            .viewer()
                            .and_then(|viewer| viewer.presentation.frame.clone());
                        let _ = library.update(app, |_, window, cx| {
                            if let Some(image) = previous {
                                image.drop_images(window);
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                    let result = view.start_viewer(name, options, origin, None, window, cx);
                    if let Err(error) = result {
                        view.error = Some(error.to_string());
                    }
                    view
                })
            },
        )?;
        let startup_error = window.update(cx, |view, window, _| {
            view.error.take().inspect(|_| window.remove_window())
        })?;
        if let Some(error) = startup_error {
            anyhow::bail!(error);
        }
        self.session_windows
            .open
            .retain(|entry| entry.handle.read(cx).is_ok());
        self.session_windows.open.push(SessionWindow {
            handle: window,
            opening_machine,
        });
        Ok(())
    }

    pub(super) fn dispatch_to_library(&mut self, command: Command, cx: &mut Context<Self>) -> bool {
        let Some(library) = self.session_windows.library else {
            return false;
        };
        let raise = matches!(
            command,
            Command::NewHost
                | Command::ImportRdp
                | Command::QuickConnect
                | Command::Connect
                | Command::Wake
                | Command::ShowLibrary
        );
        let _ = library.update(cx, |view, window, cx| {
            if raise {
                window.activate_window();
            }
            view.run_menu(command, window, cx);
        });
        true
    }
}
