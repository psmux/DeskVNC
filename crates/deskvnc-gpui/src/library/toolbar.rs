use std::time::Duration;

use gpui::{
    deferred, div, prelude::*, px, rgb, AnyElement, AppContext, Context, Div, DragMoveEvent,
    EmptyView, MouseButton, Window,
};
use remote_core::{ProtocolKind, QualityPreset};
use remote_input::{FrameFit, Shortcut};

use super::{
    app_menu::Command,
    catalog::Menu,
    catalog_view::{menu_item, menu_panel},
    onboarding::Palette,
    workspace::Axis,
    Library,
};
use crate::{icons::icon, viewer::Viewer};

struct ToolTip {
    label: &'static str,
    palette: Palette,
}

pub(super) struct ToolbarDrag(super::tabs::Id);

impl Render for ToolTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(self.palette.outline))
            .bg(rgb(self.palette.surface))
            .text_color(rgb(self.palette.primary))
            .text_size(px(12.))
            .child(self.label)
    }
}

impl Menu {
    pub(super) fn in_session_toolbar(self) -> bool {
        matches!(
            self,
            Self::Displays
                | Self::SessionStatus
                | Self::SessionScale
                | Self::SessionQuality
                | Self::SessionKeyboard
                | Self::SessionPointer
        )
    }
}

impl Library {
    pub(super) fn move_session_toolbar(
        &mut self,
        event: &DragMoveEvent<ToolbarDrag>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.active_session_id() != Some(event.drag(cx).0)
            || event.bounds.size.width <= px(0.)
        {
            return;
        }
        self.toolbar_idle = None;
        let pos = event.event.position - event.bounds.origin;
        if let Some(viewer) = self.viewer_mut() {
            viewer.toolbar_horizontal = (pos.x / event.bounds.size.width).clamp(0., 1.);
            viewer.toolbar_bottom = pos.y > event.bounds.size.height / 2.;
            cx.notify();
        }
    }

    pub(super) fn session_popup(&self) -> Div {
        let above = self.viewer().is_some_and(|viewer| viewer.toolbar_bottom);
        menu_panel(self.palette)
            .when(!above, |menu| menu.top(px(32.)))
            .when(above, |menu| menu.bottom(px(32.)))
    }

    pub(super) fn arm_toolbar(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.toolbar_idle = None;
        if self.preference("pinToolbar", false) {
            return;
        }
        let Some(id) = self.tabs.active_session_id() else {
            return;
        };
        if !self.viewer().is_some_and(|viewer| {
            viewer.presentation.input_ready && viewer.kind() != ProtocolKind::Ssh
        }) {
            return;
        }
        self.toolbar_idle = Some(cx.spawn_in(window, async move |entity, async_cx| {
            async_cx
                .background_executor()
                .timer(Duration::from_secs(3))
                .await;
            let _ = async_cx.update(|_, app| {
                entity.update(app, |view, cx| {
                    if view.tabs.active_session_id() == Some(id)
                        && !view.catalog.menu.is_some_and(Menu::in_session_toolbar)
                    {
                        if let Some(viewer) = view.viewer_mut() {
                            viewer.toolbar_collapsed = true;
                        }
                        cx.notify();
                    }
                })
            });
        }));
    }

    pub(super) fn toggle_session_toolbar(&mut self, window: &Window, cx: &mut Context<Self>) {
        let visible = self.preference("hideToolbar", false);
        if visible {
            let result = self.store.set_setting("hideToolbar", "false");
            if let Err(error) = result {
                self.set_result(Err(error.into()), cx);
                return;
            }
        }
        if let Some(viewer) = self.viewer_mut() {
            viewer.toolbar_collapsed = !visible && !viewer.toolbar_collapsed;
        }
        self.arm_toolbar(window, cx);
        cx.notify();
    }

    pub(super) fn session_toolbar(
        &self,
        viewer: &Viewer,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !viewer.presentation.input_ready
            || viewer.kind() == ProtocolKind::Ssh
            || self.preference("hideToolbar", false)
        {
            return None;
        }
        let palette = self.palette;
        let id = self.tabs.active_session_id()?;
        let mut leading = div();
        leading.style().flex_grow = Some(viewer.toolbar_horizontal);
        let mut trailing = div();
        trailing.style().flex_grow = Some(1. - viewer.toolbar_horizontal);
        let overlay = div()
            .absolute()
            .left_2()
            .right_2()
            .when(viewer.toolbar_bottom, |overlay| overlay.bottom_2())
            .when(!viewer.toolbar_bottom, |overlay| overlay.top_2())
            .flex()
            .child(leading);
        let pinned = self.preference("pinToolbar", false);
        if viewer.toolbar_collapsed {
            return Some(
                overlay
                    .child(
                        self.session_tool_button(
                            "show-session-toolbar",
                            if viewer.toolbar_bottom {
                                "chevron-up"
                            } else {
                                "chevron"
                            },
                            "Show toolbar",
                            false,
                        )
                        .occlude()
                        .on_drag(ToolbarDrag(id), |_, _, _, cx| cx.new(|_| EmptyView))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_session_toolbar(window, cx);
                        })),
                    )
                    .child(trailing)
                    .into_any_element(),
            );
        }

        let scale = self.toolbar_menu(
            Menu::SessionScale,
            "session-scale",
            "search",
            "Scaling",
            &[
                ("Fit to Window", Command::Scale(FrameFit::Fill)),
                ("Aspect Fit", Command::Scale(FrameFit::AspectFit)),
                ("Actual Size", Command::Scale(FrameFit::ActualSize)),
                ("Zoom In", Command::Zoom(1)),
                ("Zoom Out", Command::Zoom(-1)),
                ("Zoom to 100%", Command::Zoom(0)),
                ("Pan with Pointer", Command::PanEdges),
            ],
            cx,
        );
        let quality = self.toolbar_menu(
            Menu::SessionQuality,
            "session-quality",
            "activity",
            "Quality",
            if viewer.presentation.apple_encoding.is_some() {
                &[
                    (
                        "Adaptive",
                        Command::AppleQuality(remote_core::AppleEncodingPreference::Auto),
                    ),
                    (
                        "Full",
                        Command::AppleQuality(remote_core::AppleEncodingPreference::ZlibFirst),
                    ),
                ]
            } else {
                &[
                    ("Auto", Command::Quality(QualityPreset::Auto)),
                    ("Sharp", Command::Quality(QualityPreset::High)),
                    ("Balanced", Command::Quality(QualityPreset::Medium)),
                    ("Responsive", Command::Quality(QualityPreset::Low)),
                    (
                        "Black & White",
                        Command::Quality(QualityPreset::BlackAndWhite),
                    ),
                ]
            },
            cx,
        );
        let keyboard = self.toolbar_menu(
            Menu::SessionKeyboard,
            "session-keyboard",
            "keyboard",
            "Keyboard",
            &[
                (
                    "Send Ctrl+Alt+Del",
                    Command::SendShortcut(Shortcut::ControlAltDelete),
                ),
                ("Send Alt+Tab", Command::SendShortcut(Shortcut::AltTab)),
                (
                    "Send Windows / Super",
                    Command::SendShortcut(Shortcut::Super),
                ),
                ("Send Alt+F4", Command::SendShortcut(Shortcut::AltF4)),
                ("Send Escape", Command::SendShortcut(Shortcut::Escape)),
            ],
            cx,
        );
        let tool = |id, icon, label, cmd| {
            self.session_tool_button(id, icon, label, false)
                .on_click(cx.listener(move |this, _, window, cx| this.run_menu(cmd, window, cx)))
        };
        let latency = viewer
            .presentation
            .metrics
            .map(|sample| sample.wire.rtt_ms)
            .filter(|latency| latency.is_finite() && *latency > 0.);
        let latency_color = match latency {
            None => palette.secondary,
            Some(ms) if ms < 40. => 0x5bbb87,
            Some(ms) if ms < 120. => 0xe7ab5a,
            Some(_) => 0xef6c7b,
        };
        let show_details = self.catalog.menu == Some(Menu::SessionStatus);
        let graphical = matches!(viewer.kind(), ProtocolKind::Vnc | ProtocolKind::Rdp);
        let bar = div()
            .id("session-toolbar")
            .occlude()
            .max_w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .px_1()
            .py(px(2.))
            .rounded_lg()
            .border_1()
            .border_color(rgb(palette.outline))
            .bg(rgb(palette.surface))
            .shadow_lg()
            .on_hover(cx.listener(|this, hovered, window, cx| {
                if *hovered {
                    this.toolbar_idle = None;
                } else {
                    this.arm_toolbar(window, cx);
                }
            }))
            .child(
                self.session_tool_button("toolbar-drag", "grip", "Move toolbar", false)
                    .cursor(gpui::CursorStyle::OpenHand)
                    .on_drag(ToolbarDrag(id), |_, _, _, cx| cx.new(|_| EmptyView)),
            )
            .child(
                div()
                    .relative()
                    .child(
                        self.toolbar_button("session-info", "Connection status", show_details)
                            .child(div().size(px(8.)).rounded_full().bg(rgb(latency_color)))
                            .child(div().min_w(px(35.)).text_right().child(
                                latency.map_or_else(|| "–".to_owned(), |ms| format!("{ms:.0}ms")),
                            ))
                            .children(
                                viewer
                                    .presentation
                                    .screen_mode
                                    .as_ref()
                                    .map(|mode| div().px_1().child(mode.label())),
                            )
                            .children(viewer.presentation.boundary_route.map(|direct| {
                                div()
                                    .px_1()
                                    .border_1()
                                    .border_color(rgb(palette.outline))
                                    .rounded_sm()
                                    .child(if direct { "Direct" } else { "Relay" })
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_menu(Menu::SessionStatus, cx);
                            })),
                    )
                    .children(show_details.then(|| {
                        deferred(
                            self.session_popup()
                                .left_0()
                                .w(px(240.))
                                .px_3()
                                .py_2()
                                .child(self.connection_details(viewer)),
                        )
                        .with_priority(2)
                    })),
            )
            .when(viewer.presentation.frame.is_some(), |bar| bar.child(scale))
            .children(self.display_menu(viewer, cx))
            .child(self.toolbar_menu(
                Menu::SessionPointer,
                "session-pointer",
                "pointer",
                "Pointers",
                &[
                    (
                        if viewer.show_remote_cursor {
                            "☑ Show the remote pointer"
                        } else {
                            "Show the remote pointer"
                        },
                        Command::RemotePointer,
                    ),
                    (
                        "Standard arrow",
                        Command::LocalPointer(crate::viewer::LocalCursor::Standard),
                    ),
                    (
                        "Dot",
                        Command::LocalPointer(crate::viewer::LocalCursor::Dot),
                    ),
                    (
                        "Hidden",
                        Command::LocalPointer(crate::viewer::LocalCursor::Hidden),
                    ),
                ],
                cx,
            ))
            .when(graphical, |bar| bar.child(quality))
            .child(keyboard)
            .child(tool(
                "toolbar-clipboard",
                "clipboard",
                "Send clipboard",
                Command::ClipboardSend,
            ))
            .when(graphical, |bar| {
                bar.child(tool("session-files", "folder", "Files", Command::Files))
                    .child(tool(
                        "session-terminal",
                        "terminal",
                        "Terminal",
                        Command::Terminal,
                    ))
            })
            .child(tool(
                "toolbar-fullscreen",
                "fullscreen",
                "Fullscreen",
                Command::Fullscreen,
            ))
            .when(self.session_windows.library.is_none(), |bar| {
                bar.child(tool(
                    "toolbar-split-right",
                    "split-right",
                    "Split Right",
                    Command::Split(Axis::Row),
                ))
                .child(tool(
                    "toolbar-split-down",
                    "split-down",
                    "Split Down",
                    Command::Split(Axis::Column),
                ))
            })
            .child(
                self.session_tool_button(
                    "toolbar-view-only",
                    "eye",
                    "View Only",
                    viewer.view_only
                        || viewer.kind() == ProtocolKind::Boundary
                            && !viewer.presentation.boundary_control(),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run_menu(Command::ViewOnly, window, cx);
                })),
            )
            .when(viewer.presentation.frame.is_some(), |bar| {
                bar.child(tool(
                    "toolbar-screenshot",
                    "camera",
                    "Screenshot",
                    Command::Screenshot,
                ))
                .child(tool(
                    "toolbar-refresh",
                    "refresh",
                    "Refresh",
                    Command::Refresh,
                ))
            })
            .child(
                self.session_tool_button("pin-toolbar", "pin", "Pin toolbar", pinned)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let pinned = !this.preference("pinToolbar", false);
                        let result = this
                            .store
                            .set_setting("pinToolbar", if pinned { "true" } else { "false" });
                        this.set_result(result.map_err(Into::into), cx);
                        this.arm_toolbar(window, cx);
                    })),
            )
            .child(tool(
                "toolbar-collapse",
                if viewer.toolbar_bottom {
                    "chevron"
                } else {
                    "chevron-up"
                },
                "Collapse toolbar",
                Command::Toolbar,
            ))
            .child(
                self.session_tool_button("back", "close", "Disconnect", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.request_disconnect(window, cx);
                    })),
            );
        Some(overlay.child(bar).child(trailing).into_any_element())
    }

    pub(super) fn toolbar_menu_backdrop(&self, cx: &Context<Self>) -> Option<gpui::Stateful<Div>> {
        self.catalog
            .menu
            .is_some_and(Menu::in_session_toolbar)
            .then(|| {
                div()
                    .id("session-toolbar-menu-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.catalog.menu = None;
                            this.arm_toolbar(window, cx);
                            this.activate_viewer_input(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
            })
    }

    pub(super) fn session_tool_button(
        &self,
        id: &'static str,
        symbol: &'static str,
        label: &'static str,
        selected: bool,
    ) -> gpui::Stateful<Div> {
        let color = if selected {
            self.palette.accent
        } else {
            self.palette.secondary
        };
        self.toolbar_button(id, label, selected)
            .child(icon(symbol, 14., color))
    }

    fn toolbar_button(
        &self,
        id: &'static str,
        label: &'static str,
        selected: bool,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        div()
            .id(id)
            .h(px(26.))
            .min_w(px(26.))
            .px_1()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .gap_1()
            .rounded_md()
            .bg(rgb(if selected {
                palette.selected
            } else {
                palette.surface
            }))
            .hover(|style| style.bg(rgb(palette.selected)))
            .cursor_pointer()
            .tooltip(move |_, cx| cx.new(|_| ToolTip { label, palette }).into())
    }

    fn toolbar_menu(
        &self,
        menu: Menu,
        id: &'static str,
        symbol: &'static str,
        label: &'static str,
        options: &[(&'static str, Command)],
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = self.palette;
        let open = self.catalog.menu == Some(menu);
        div()
            .relative()
            .child(
                self.session_tool_button(id, symbol, label, open)
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_menu(menu, cx))),
            )
            .children(open.then(|| {
                deferred(
                    self.session_popup()
                        .left_0()
                        .w(px(150.))
                        .children(options.iter().map(|&(label, command)| {
                            menu_item(palette, label, label).on_click(cx.listener(
                                move |this, _, window, cx| this.run_menu(command, window, cx),
                            ))
                        })),
                )
                .with_priority(2)
            }))
            .into_any_element()
    }
}
