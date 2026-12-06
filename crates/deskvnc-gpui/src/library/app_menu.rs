#[cfg(not(target_os = "macos"))]
use gpui::{div, prelude::*, px, rgb, Div};
use gpui::{Context, Keystroke, Window};
use remote_core::{AppleCommand, AppleEncodingPreference, ClientCommand, QualityPreset};

#[cfg(not(target_os = "macos"))]
use super::catalog_view::menu_panel;
use super::{catalog::Menu, workspace::Axis, Field, Library};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Command {
    NewHost,
    ImportRdp,
    QuickConnect,
    Connect,
    Wake,
    CloseWindow,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Disconnect,
    Reconnect,
    Fullscreen,
    Scale(remote_input::FrameFit),
    Zoom(i8),
    PanEdges,
    Display(Option<u32>),
    NextDisplay,
    SeparateDisplays,
    JoinDisplays,
    ResizeDesktop(u16, u16),
    FollowWindow,
    RemotePointer,
    LocalPointer(crate::viewer::LocalCursor),
    HideToolbar,
    ClipboardSend,
    ClipboardSettings,
    ClipboardReceive,
    Screenshot,
    ConnectionInfo,
    Quality(QualityPreset),
    AppleQuality(AppleEncodingPreference),
    AlwaysRefresh,
    Toolbar,
    ViewOnly,
    Refresh,
    ReleaseKeys,
    SendShortcut(remote_input::Shortcut),
    ShowLibrary,
    NextTab,
    PreviousTab,
    CloseTab,
    Split(Axis),
    NextPane,
    PreviousPane,
    MaximizePane,
    EvenPanes,
    Arrange(usize),
    ClosePane,
    Minimize,
    Maximize,
    About,
    CheckUpdates,
    Settings,
    Files,
    Terminal,
    Project,
    Contact,
    #[cfg(target_os = "macos")]
    Quit,
}

#[derive(Clone, Copy)]
enum Item {
    Action(&'static str, Command, &'static str),
    Disabled(&'static str),
    Separator,
    Submenu(&'static str, &'static [Item]),
    #[cfg(target_os = "macos")]
    Services,
}

use Command::*;
use Item::{Action, Disabled, Separator, Submenu};

#[cfg(not(target_os = "macos"))]
const PRIMARY: &str = "Ctrl";
#[cfg(target_os = "macos")]
const FULLSCREEN: &str = "Cmd+Ctrl+F";
#[cfg(not(target_os = "macos"))]
const FULLSCREEN: &str = "F11";

const MENUS: &[(Menu, &str, &[Item])] = &[
    #[cfg(target_os = "macos")]
    (
        Menu::Application,
        "DeskVNCViewer",
        &[
            Action("About DeskVNCViewer", About, ""),
            Action("Check for Updates…", CheckUpdates, ""),
            Separator,
            Action("Settings…", Settings, "Primary+,"),
            Separator,
            Item::Services,
            Separator,
            Disabled("Hide DeskVNCViewer"),
            Disabled("Hide Others"),
            Disabled("Show All"),
            Separator,
            Action("Quit DeskVNCViewer", Quit, "Primary+Q"),
        ],
    ),
    (
        Menu::File,
        "File",
        &[
            Action("New Host…", NewHost, "Primary+N"),
            Action("Import Remote Desktop File…", ImportRdp, ""),
            Action("Connect to…", QuickConnect, "Primary+T"),
            Separator,
            Action("Close Window", CloseWindow, "Primary+W"),
        ],
    ),
    (
        Menu::Edit,
        "Edit",
        &[
            Action("Undo", Undo, "Primary+Z"),
            Action("Redo", Redo, "Primary+Shift+Z"),
            Separator,
            Action("Cut", Cut, "Primary+X"),
            Action("Copy", Copy, "Primary+C"),
            Action("Paste", Paste, "Primary+V"),
            Action("Select All", SelectAll, "Primary+A"),
        ],
    ),
    (
        Menu::Connection,
        "Connection",
        &[
            Action("Connect", Connect, ""),
            Action("Disconnect", Disconnect, "Primary+Shift+D"),
            Action("Reconnect Now", Reconnect, ""),
            Separator,
            Action("Wake with Wake-on-LAN", Wake, ""),
        ],
    ),
    (
        Menu::View,
        "View",
        &[
            Action("Toggle Fullscreen", Fullscreen, FULLSCREEN),
            Separator,
            Action("Fit to Window", Scale(remote_input::FrameFit::Fill), ""),
            Action("Aspect Fit", Scale(remote_input::FrameFit::AspectFit), ""),
            Action("Actual Size", Scale(remote_input::FrameFit::ActualSize), ""),
            Action("Remote Resize (Match Window)", FollowWindow, ""),
            Separator,
            Action("Zoom In", Zoom(1), "Primary+="),
            Action("Zoom Out", Zoom(-1), "Primary+-"),
            Action("Zoom to 100%", Zoom(0), "Primary+0"),
            Disabled("Lock Zoom (Ignore Pinch)"),
            Action("Pan with Pointer", PanEdges, ""),
            Separator,
            Submenu(
                "Displays",
                &[
                    Action("All Displays", Display(None), ""),
                    Action("Next Display", NextDisplay, ""),
                    Action("Separate Windows", SeparateDisplays, ""),
                    Action("Join Windows", JoinDisplays, ""),
                ],
            ),
            Submenu(
                "Resolution",
                &[
                    Disabled("Match This Window When Connecting"),
                    Action("Match This Window, and Keep Matching", FollowWindow, ""),
                    Separator,
                    Action("1280 x 720", ResizeDesktop(1280, 720), ""),
                    Action("1366 x 768", ResizeDesktop(1366, 768), ""),
                    Action("1600 x 900", ResizeDesktop(1600, 900), ""),
                    Action("1920 x 1080", ResizeDesktop(1920, 1080), ""),
                    Action("2560 x 1440", ResizeDesktop(2560, 1440), ""),
                    Action("3440 x 1440", ResizeDesktop(3440, 1440), ""),
                    Action("3840 x 2160", ResizeDesktop(3840, 2160), ""),
                ],
            ),
            Submenu(
                "Pointers",
                &[
                    Action("Show the Remote Pointer", RemotePointer, ""),
                    Separator,
                    Action(
                        "My Pointer: Standard Arrow",
                        LocalPointer(crate::viewer::LocalCursor::Standard),
                        "",
                    ),
                    Action(
                        "My Pointer: Dot",
                        LocalPointer(crate::viewer::LocalCursor::Dot),
                        "",
                    ),
                    Action(
                        "My Pointer: Hidden",
                        LocalPointer(crate::viewer::LocalCursor::Hidden),
                        "",
                    ),
                ],
            ),
            Separator,
            Action("Show/Hide Toolbar", Toolbar, "Primary+Shift+M"),
            Action("Hide the Floating Toolbar", HideToolbar, ""),
        ],
    ),
    (
        Menu::Session,
        "Session",
        &[
            Action("Connection Info…", ConnectionInfo, ""),
            Separator,
            Action(
                "Apple Adaptive Quality",
                AppleQuality(AppleEncodingPreference::Auto),
                "",
            ),
            Action(
                "Apple Full Quality",
                AppleQuality(AppleEncodingPreference::ZlibFirst),
                "",
            ),
            Submenu(
                "Quality",
                &[
                    Action(
                        "Auto (sharp when idle, faster under load)",
                        Quality(QualityPreset::Auto),
                        "",
                    ),
                    Action(
                        "Sharp (best picture, never adapts)",
                        Quality(QualityPreset::High),
                        "",
                    ),
                    Action("Balanced", Quality(QualityPreset::Medium), ""),
                    Action(
                        "Responsive (softer picture, lowest lag)",
                        Quality(QualityPreset::Low),
                        "",
                    ),
                    Action("Black & White", Quality(QualityPreset::BlackAndWhite), ""),
                    Separator,
                    Submenu(
                        "Gray Levels",
                        &[
                            Disabled("256 Levels"),
                            Disabled("16 Levels"),
                            Disabled("8 Levels"),
                            Disabled("4 Levels"),
                            Disabled("2 Levels"),
                            Disabled("1-bit (Dithered)"),
                        ],
                    ),
                    Separator,
                    Action("Always Request Fresh Frames", AlwaysRefresh, ""),
                ],
            ),
            Action("View Only", ViewOnly, ""),
            Action("Refresh Screen", Refresh, ""),
            Separator,
            Submenu(
                "Keyboard",
                &[
                    Disabled("Pass System Shortcuts to Remote"),
                    Separator,
                    Action(
                        "Send Ctrl+Alt+Del",
                        SendShortcut(remote_input::Shortcut::ControlAltDelete),
                        "",
                    ),
                    Action(
                        "Send Cmd/Alt+Tab",
                        SendShortcut(remote_input::Shortcut::AltTab),
                        "",
                    ),
                    Action(
                        "Send Windows/Super Key",
                        SendShortcut(remote_input::Shortcut::Super),
                        "",
                    ),
                    Action(
                        "Send Alt+F4",
                        SendShortcut(remote_input::Shortcut::AltF4),
                        "",
                    ),
                    Action(
                        "Send Escape",
                        SendShortcut(remote_input::Shortcut::Escape),
                        "",
                    ),
                    Separator,
                    Action("Release All Keys", ReleaseKeys, ""),
                ],
            ),
            Separator,
            Action("Send Clipboard to Remote", ClipboardSend, ""),
            Action("Copy Remote Clipboard", ClipboardReceive, ""),
            Action("Clipboard Synchronization…", ClipboardSettings, ""),
            Action("File Transfer…", Files, ""),
            Action("Terminal…", Terminal, ""),
            Action("Save Screenshot", Screenshot, ""),
        ],
    ),
    (
        Menu::Window,
        "Window",
        &[
            Action("Show Library", ShowLibrary, "Primary+Shift+L"),
            Action("Next Tab", NextTab, "Ctrl+Tab"),
            Action("Previous Tab", PreviousTab, "Ctrl+Shift+Tab"),
            Action("Close Tab", CloseTab, "Primary+Shift+W"),
            Separator,
            Action("Split Right", Split(Axis::Row), "Primary+Alt+D"),
            Action("Split Down", Split(Axis::Column), "Primary+Alt+Shift+D"),
            Action("Next Pane", NextPane, "Primary+Alt+]"),
            Action("Previous Pane", PreviousPane, "Primary+Alt+["),
            Action("Maximise Pane", MaximizePane, "Primary+Alt+Z"),
            Action("Even Out Panes", EvenPanes, "Primary+Alt+="),
            Submenu(
                "Arrange",
                &[
                    Action("2 Panes", Arrange(2), ""),
                    Action("3 Panes", Arrange(3), ""),
                    Action("4 Panes", Arrange(4), ""),
                    Action("6 Panes", Arrange(6), ""),
                    Action("8 Panes", Arrange(8), ""),
                    Action("9 Panes", Arrange(9), ""),
                    Action("12 Panes", Arrange(12), ""),
                ],
            ),
            Action("Close Pane", ClosePane, "Primary+Alt+W"),
            Separator,
            Action("Minimize", Minimize, ""),
            Action("Maximize", Maximize, ""),
            Separator,
            Action("Close Window", CloseWindow, "Primary+W"),
        ],
    ),
    (
        Menu::Help,
        "Help",
        &[
            Action("DeskVNCViewer Help", About, ""),
            Separator,
            Action("Project Page", Project, ""),
            Action("Contact Developer…", Contact, ""),
            #[cfg(not(target_os = "macos"))]
            Separator,
            #[cfg(not(target_os = "macos"))]
            Action("Check for Updates…", CheckUpdates, ""),
            #[cfg(not(target_os = "macos"))]
            Action("About DeskVNCViewer", About, ""),
            #[cfg(not(target_os = "macos"))]
            Action("Settings…", Settings, "Primary+,"),
        ],
    ),
];

impl Library {
    pub(super) fn app_shortcut(&self, key: &Keystroke) -> Option<Command> {
        MENUS
            .iter()
            .flat_map(|(_, _, items)| *items)
            .find_map(|item| {
                let Action(_, command, shortcut) = *item else {
                    return None;
                };
                if shortcut.is_empty() || (command.is_edit() && self.field.is_none()) {
                    return None;
                }
                matches_shortcut(key, shortcut).then_some(command)
            })
    }

    fn menu_enabled(&self, command: Command, cx: &Context<Self>) -> bool {
        match command {
            NewHost | ImportRdp | QuickConnect | Connect => self.onboarding.is_none(),
            Wake => self
                .selected_host()
                .is_some_and(|host| host.wol_mac.is_some()),
            Undo | Redo | Cut | Copy | Paste | SelectAll => self.can_edit_field(command),
            Disconnect | Toolbar => self.viewer().is_some(),
            Files => self.viewer().is_some_and(|viewer| {
                viewer.presentation.input_ready
                    && viewer.kind() != remote_core::ProtocolKind::Boundary
            }),
            Terminal => self.viewer().is_some_and(|viewer| {
                viewer.presentation.input_ready
                    && matches!(
                        viewer.kind(),
                        remote_core::ProtocolKind::Vnc | remote_core::ProtocolKind::Rdp
                    )
            }),
            ViewOnly => self
                .viewer()
                .is_some_and(|viewer| viewer.presentation.input_ready),
            SendShortcut(_) => self.viewer().is_some_and(|viewer| {
                viewer.kind() != remote_core::ProtocolKind::Ssh && viewer.can_enable_input()
            }),
            ClipboardSettings => self.viewer().is_some_and(|viewer| {
                matches!(
                    viewer.kind(),
                    remote_core::ProtocolKind::Vnc | remote_core::ProtocolKind::Rdp
                )
            }),
            Reconnect => self.viewer().is_some_and(crate::viewer::Viewer::can_retry),
            Scale(_) | Zoom(_) | PanEdges | ClipboardSend => self
                .viewer()
                .is_some_and(|viewer| viewer.presentation.input_ready),
            Display(_) | NextDisplay => self.viewer().is_some_and(|viewer| {
                viewer.presentation.input_ready && viewer.display_choices().len() > 1
            }),
            RemotePointer | LocalPointer(_) | HideToolbar => self.viewer().is_some_and(|viewer| {
                viewer.presentation.input_ready && viewer.presentation.frame.is_some()
            }),
            ResizeDesktop(_, _) | FollowWindow => self.viewer().is_some_and(|viewer| {
                viewer.presentation.input_ready && viewer.kind() == remote_core::ProtocolKind::Rdp
            }),
            JoinDisplays => self.has_display_windows(cx),
            SeparateDisplays => {
                !self.has_display_windows(cx)
                    && self.viewer().is_some_and(|viewer| {
                        viewer
                            .presentation
                            .apple_displays
                            .as_ref()
                            .is_some_and(|layout| layout.can_select && layout.displays.len() > 1)
                    })
            }
            Screenshot => self
                .viewer()
                .is_some_and(|viewer| viewer.presentation.frame.is_some()),
            ClipboardReceive => self.viewer().is_some_and(|viewer| {
                viewer.presentation.input_ready && viewer.presentation.clipboard().is_some()
            }),
            AppleQuality(_) => self.viewer().is_some_and(|viewer| {
                viewer.presentation.input_ready && viewer.presentation.apple_encoding.is_some()
            }),
            Quality(_) => self.viewer().is_some_and(|viewer| {
                viewer.presentation.input_ready && viewer.presentation.apple_encoding.is_none()
            }),
            ConnectionInfo | AlwaysRefresh | Refresh | ReleaseKeys => self
                .viewer()
                .is_some_and(|viewer| viewer.presentation.input_ready),
            ShowLibrary | CloseTab => {
                self.session_windows.library.is_some() || self.tabs.active().is_some()
            }
            Split(_) => self.session_windows.library.is_none() && self.viewer().is_some(),
            NextPane | PreviousPane | MaximizePane | EvenPanes => self
                .tabs
                .active_workspace()
                .is_some_and(|workspace| workspace.root.panes().nth(1).is_some()),
            ClosePane | Arrange(_) => {
                self.session_windows.library.is_none() && self.tabs.active().is_some()
            }
            NextTab | PreviousTab => {
                self.session_windows.library.is_some() || !self.tabs.is_empty()
            }
            _ => true,
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn menu_checked(&self, command: Command) -> Option<bool> {
        let viewer = self.viewer()?;
        match command {
            Quality(preset) => Some(viewer.quality == preset),
            AppleQuality(mode) => Some(viewer.presentation.apple_encoding == Some(mode)),
            AlwaysRefresh => Some(viewer.always_refresh),
            Scale(fit) => Some(viewer.fit == fit),
            Display(id) => Some(viewer.active_display() == id),
            PanEdges => Some(viewer.pan_edges),
            FollowWindow => Some(viewer.follow_window),
            RemotePointer => Some(viewer.show_remote_cursor),
            LocalPointer(mode) => Some(viewer.local_cursor == mode),
            HideToolbar => Some(self.preference("hideToolbar", false)),
            ViewOnly => Some(
                viewer.view_only
                    || viewer.kind() == remote_core::ProtocolKind::Boundary
                        && !viewer.presentation.boundary_control(),
            ),
            _ => None,
        }
    }

    pub(super) fn run_menu(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .catalog
            .menu
            .take()
            .is_some_and(Menu::in_session_toolbar)
        {
            self.arm_toolbar(window, cx);
        }
        self.menu_path.clear();
        cx.notify();
        if matches!(
            command,
            NewHost
                | ImportRdp
                | QuickConnect
                | Connect
                | Wake
                | ShowLibrary
                | NextTab
                | PreviousTab
                | CloseTab
        ) && self.dispatch_to_library(command, cx)
        {
            return;
        }
        if !self.menu_enabled(command, cx) {
            return;
        }
        match command {
            NewHost | ImportRdp | QuickConnect => {
                self.select_tab(None, window, cx);
                match command {
                    NewHost => self.edit_host(None, window, cx),
                    ImportRdp => self.import_rdp(window, cx),
                    QuickConnect => self.select(Field::QuickConnect, window, cx),
                    _ => unreachable!(),
                }
            }
            CloseWindow => window.remove_window(),
            Connect => {
                if let Some(host) = self.selected_host().cloned() {
                    let result = self.start_host(&host, window, cx);
                    self.set_result(result, cx);
                } else {
                    self.select_tab(None, window, cx);
                    if self.quick_connect.trim().is_empty() {
                        self.select(Field::QuickConnect, window, cx);
                    } else {
                        let result = self.quick_connect(window, cx);
                        self.set_result(result, cx);
                    }
                }
            }
            Wake => {
                if let Some(host) = self.selected_host().cloned() {
                    self.wake_host(host, cx);
                }
            }
            Undo | Redo | Cut | Copy | Paste | SelectAll => self.edit_field(command, cx),
            Disconnect => self.close_viewer(window, cx),
            Toolbar => self.toggle_session_toolbar(window, cx),
            ViewOnly => {
                self.toggle_view_only(cx);
                self.activate_viewer_input(window, cx);
            }
            Reconnect => {
                let result = self.retry_viewer(window, cx);
                self.set_result(result, cx);
            }
            Scale(fit) => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.fit = fit;
                    viewer.zoom = 1.;
                    viewer.pan_pointer.set(None);
                    let result = self.update_session_view(|settings| settings.set_fit(fit));
                    self.set_result(result, cx);
                }
            }
            Zoom(delta) => {
                if let Some(viewer) = self.viewer_mut() {
                    if delta == 0 {
                        viewer.fit = remote_input::FrameFit::ActualSize;
                        viewer.zoom = 1.;
                    } else {
                        viewer.zoom =
                            (viewer.zoom * 1.15_f32.powi(i32::from(delta))).clamp(0.25, 8.);
                    }
                    let (fit, zoom) = (viewer.fit, viewer.zoom);
                    viewer.pan_pointer.set(None);
                    let result = self.update_session_view(|settings| {
                        settings.set_fit(fit);
                        settings.set_zoom(zoom);
                    });
                    self.set_result(result, cx);
                }
            }
            PanEdges => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.pan_edges = !viewer.pan_edges;
                    viewer.pan_pointer.set(None);
                    let enabled = viewer.pan_edges;
                    let result =
                        self.update_session_view(|settings| settings.set_pan_edges(enabled));
                    self.set_result(result, cx);
                }
            }
            Screenshot => self.save_screenshot(window, cx),
            ClipboardSend => {
                let boundary = self
                    .viewer()
                    .is_some_and(|viewer| viewer.kind() == remote_core::ProtocolKind::Boundary);
                if !boundary || self.activate_viewer_input(window, cx) {
                    self.send_clipboard(true, cx);
                }
            }
            ClipboardSettings => self.show_clipboard_settings(cx),
            ClipboardReceive => {
                if let Some(text) = self
                    .viewer()
                    .and_then(|viewer| viewer.presentation.clipboard().map(AsRef::as_ref))
                {
                    let item = gpui::ClipboardItem::new_string(text.to_owned());
                    cx.write_to_clipboard(item);
                }
            }
            Fullscreen => window.toggle_fullscreen(),
            Display(id) => self.select_session_display(id, cx),
            SeparateDisplays => {
                let result = self.open_apple_display_windows(window, cx);
                self.set_result(result, cx);
            }
            JoinDisplays => {
                self.close_display_windows(cx);
                self.focus.focus(window);
            }
            NextDisplay => {
                if let Some(viewer) = self.viewer() {
                    let screens = viewer.display_choices();
                    let next = match viewer.active_display() {
                        None => screens.first(),
                        Some(id) => screens
                            .iter()
                            .position(|screen| screen.0 == id)
                            .and_then(|index| screens.get(index + 1)),
                    }
                    .map(|screen| screen.0);
                    self.select_session_display(next, cx);
                }
            }
            ResizeDesktop(width, height) => {
                if let Some(viewer) = self.viewer_mut() {
                    let result = viewer.command(ClientCommand::RequestResize { width, height });
                    if result.is_ok() {
                        viewer.follow_window = false;
                        viewer.requested_size = Some((width, height));
                    }
                    self.set_result(result, cx);
                }
            }
            FollowWindow => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.follow_window = true;
                    viewer.requested_size = None;
                }
                self.window_resized(window, cx);
            }
            RemotePointer => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.show_remote_cursor = !viewer.show_remote_cursor;
                }
            }
            LocalPointer(mode) => self.set_local_cursor(mode, cx),
            HideToolbar => {
                let hide = !self.preference("hideToolbar", false);
                let result = self
                    .store
                    .set_setting("hideToolbar", if hide { "true" } else { "false" });
                self.set_result(result.map_err(Into::into), cx);
            }
            ConnectionInfo => {
                self.release_viewer_input(cx);
                self.connection_info = true;
            }
            Quality(preset) => {
                if let Some(viewer) = self.viewer_mut() {
                    let result = viewer.set_quality(preset).and_then(|()| {
                        self.update_session_view(|settings| settings.set_quality(preset))
                    });
                    self.set_result(result, cx);
                }
            }
            AppleQuality(mode) => {
                if let Some(viewer) = self.viewer() {
                    let result = viewer
                        .command(ClientCommand::Apple(AppleCommand::SetEncoding(mode)))
                        .and_then(|()| {
                            self.update_session_view(|settings| settings.set_apple_encoding(mode))
                        });
                    self.set_result(result, cx);
                }
            }
            AlwaysRefresh => {
                if let Some(viewer) = self.viewer_mut() {
                    let result = viewer.toggle_always_refresh();
                    self.set_result(result, cx);
                }
            }
            Refresh => self.viewer_command(ClientCommand::Refresh, cx),
            ReleaseKeys => self.release_viewer_input(cx),
            SendShortcut(shortcut) => {
                if self.activate_viewer_input(window, cx) {
                    if let Some(viewer) = self.viewer() {
                        let result = viewer.input.shortcut(shortcut).map_err(Into::into);
                        self.set_result(result, cx);
                    }
                }
            }
            ShowLibrary => self.select_tab(None, window, cx),
            NextTab => self.select_relative_tab(1, window, cx),
            PreviousTab => self.select_relative_tab(-1, window, cx),
            CloseTab => {
                if let Some(id) = self.tabs.active() {
                    self.close_tab(id, window, cx);
                }
            }
            Split(axis) => self.split_pane(axis, window, cx),
            NextPane => self.cycle_pane(1, window, cx),
            PreviousPane => self.cycle_pane(-1, window, cx),
            MaximizePane => {
                if let Some(workspace) = self.tabs.active_workspace_mut() {
                    workspace.zoomed = !workspace.zoomed;
                }
            }
            EvenPanes => {
                if let Some(workspace) = self.tabs.active_workspace_mut() {
                    workspace.root.even();
                }
            }
            Arrange(count) => self.arrange_panes(count, window, cx),
            ClosePane => {
                if let Some(target) = self.focused_pane() {
                    self.close_pane(target, window, cx);
                }
            }
            Minimize => window.minimize_window(),
            Maximize if !window.is_maximized() => window.zoom_window(),
            Maximize => {}
            About => self.show_about(cx),
            CheckUpdates => {
                self.open_preferences(cx);
                self.preferences = Some(super::preferences::Preferences::Updates);
                self.check_updates(false, cx);
            }
            Settings => self.open_preferences(cx),
            Files => self.open_files(window, cx),
            Terminal => self.open_sidecar_terminal(window, cx),
            Project => cx.open_url(super::about::PROJECT_URL),
            Contact => cx.open_url(super::about::CONTACT_URL),
            #[cfg(target_os = "macos")]
            Quit => cx.quit(),
        }
    }

    fn viewer_command(&mut self, command: ClientCommand, cx: &mut Context<Self>) {
        if let Some(viewer) = self.viewer() {
            let result = viewer.command(command);
            self.set_result(result, cx);
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn app_menu_bar(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .items_center()
            .h(px(21.))
            .flex_shrink_0()
            .px_1()
            .bg(rgb(0xf6f7fa))
            .text_color(rgb(0x20232b))
            .children(MENUS.iter().map(|&(menu, title, items)| {
                div()
                    .relative()
                    .child(
                        div()
                            .id(title)
                            .px(px(6.))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(0xdce9fa)))
                            .child(title)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu_path.clear();
                                this.toggle_menu(menu, cx);
                            })),
                    )
                    .children((self.catalog.menu == Some(menu)).then(|| {
                        gpui::deferred(
                            self.app_menu_panel(items, 0, cx)
                                .top(px(21.))
                                .left_0()
                                .text_color(rgb(palette.primary)),
                        )
                        .with_priority(2)
                    }))
            }))
    }

    #[cfg(not(target_os = "macos"))]
    fn app_menu_panel(&self, items: &[Item], level: usize, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        menu_panel(palette)
            .min_w(px(212.))
            .children(items.iter().enumerate().map(|(index, item)| {
                match *item {
                    Separator => div()
                        .my_1()
                        .h(px(1.))
                        .bg(rgb(palette.outline))
                        .into_any_element(),
                    Action(label, command, shortcut) => {
                        let enabled = self.menu_enabled(command, cx);
                        let check = self.menu_checked(command);
                        menu_row(label, check, shortcut.replace("Primary", PRIMARY))
                            .id(label)
                            .when(enabled, |row| {
                                row.cursor_pointer()
                                    .hover(|style| style.bg(rgb(palette.selected)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.run_menu(command, window, cx)
                                    }))
                            })
                            .when(!enabled, |row| row.text_color(rgb(palette.secondary)))
                            .on_hover(cx.listener(move |this, hovered, _, cx| {
                                if *hovered && this.menu_path.len() > level {
                                    this.menu_path.truncate(level);
                                    cx.notify();
                                }
                            }))
                            .into_any_element()
                    }
                    Disabled(label) => menu_row(label, None, String::new())
                        .text_color(rgb(palette.secondary))
                        .into_any_element(),
                    Submenu(label, children) => div()
                        .relative()
                        .child(
                            menu_row(label, None, "›".to_owned())
                                .id(label)
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(palette.selected)))
                                .on_hover(cx.listener(move |this, hovered, _, cx| {
                                    if *hovered && this.menu_path.get(level) != Some(&index) {
                                        this.menu_path.truncate(level);
                                        this.menu_path.push(index);
                                        cx.notify();
                                    }
                                })),
                        )
                        .children((self.menu_path.get(level) == Some(&index)).then(|| {
                            self.app_menu_panel(children, level + 1, cx)
                                .left_full()
                                .top_0()
                        }))
                        .into_any_element(),
                }
            }))
    }
}

impl Command {
    pub(super) fn is_edit(self) -> bool {
        matches!(self, Undo | Redo | Cut | Copy | Paste | SelectAll)
    }
}

fn matches_shortcut(key: &Keystroke, shortcut: &str) -> bool {
    let mut keys = shortcut.split('+').peekable();
    let mut modifiers = gpui::Modifiers::default();
    while let Some(part) = keys.next() {
        if keys.peek().is_none() {
            return key.modifiers == modifiers && key.key.eq_ignore_ascii_case(part);
        }
        match part {
            "Primary" if cfg!(target_os = "macos") => modifiers.platform = true,
            "Primary" | "Ctrl" => modifiers.control = true,
            "Cmd" => modifiers.platform = true,
            "Shift" => modifiers.shift = true,
            "Alt" => modifiers.alt = true,
            _ => return false,
        }
    }
    false
}

#[cfg(not(target_os = "macos"))]
fn menu_row(label: &'static str, check: Option<bool>, hint: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py(px(4.))
        .rounded_sm()
        .whitespace_nowrap()
        .child(
            div()
                .w(px(10.))
                .child(if check == Some(true) { "✓" } else { "" }),
        )
        .child(div().flex_1().child(label))
        .child(hint)
}

#[cfg(target_os = "macos")]
#[derive(Clone, PartialEq, gpui::Action)]
#[action(no_json)]
pub(super) struct AppMenuAction(pub(super) Command);

#[cfg(target_os = "macos")]
impl Library {
    pub fn install_native_menu(cx: &gpui::App) {
        use gpui::{Menu, MenuItem, NoAction, SystemMenuType};
        fn build(name: &'static str, items: &[Item]) -> Menu {
            Menu {
                name: name.into(),
                items: items
                    .iter()
                    .map(|item| match *item {
                        Action(label, command, _) => {
                            MenuItem::action(label, AppMenuAction(command))
                        }
                        Disabled(label) => MenuItem::action(label, NoAction {}),
                        Separator => MenuItem::separator(),
                        Submenu(label, children) => MenuItem::submenu(build(label, children)),
                        Item::Services => {
                            MenuItem::os_submenu("Services", SystemMenuType::Services)
                        }
                    })
                    .collect(),
            }
        }
        cx.set_menus(
            MENUS
                .iter()
                .map(|&(_, name, items)| build(name, items))
                .collect(),
        );
    }

    pub(super) fn on_native_menu(
        &mut self,
        event: &AppMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_menu(event.0, window, cx);
    }
}
