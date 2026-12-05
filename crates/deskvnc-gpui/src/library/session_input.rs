use std::{cell::RefCell, rc::Rc, time::Instant};

use gpui::{
    canvas, div, prelude::*, px, rgb, AnyElement, Context, Keystroke, MouseButton, Pixels, Point,
    ScrollDelta, Window,
};
use remote_core::driver::TrySendFailed;
use remote_input::{Button, Input, Modifiers, Viewport};

use super::Library;
use crate::viewer::LocalCursor;

impl Library {
    pub(super) fn set_local_cursor(&mut self, mode: LocalCursor, cx: &mut Context<Self>) {
        let result = self.store.set_setting("localCursor", mode.setting());
        if result.is_ok() {
            if let Some(viewer) = self.viewer_mut() {
                viewer.local_cursor = mode;
            }
        }
        self.set_result(result.map_err(Into::into), cx);
    }

    pub fn observe_input_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_bounds(window, |this, window, cx| this.window_resized(window, cx))
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.activate_viewer_input(window, cx);
            } else {
                this.release_viewer_input(cx);
            }
        })
        .detach();
        cx.on_focus(&self.focus, window, |this, window, cx| {
            this.activate_viewer_input(window, cx);
        })
        .detach();
        cx.on_blur(&self.focus, window, |this, _, cx| {
            this.release_viewer_input(cx);
        })
        .detach();
    }

    pub(super) fn window_resized(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.tabs.active_workspace() else {
            return;
        };
        let sessions: Vec<_> = workspace
            .root
            .panes()
            .filter_map(|pane| pane.session)
            .filter(|id| {
                self.tabs.sessions.get(id).is_some_and(|slot| {
                    slot.viewer.follow_window || slot.viewer.presentation.apple_displays.is_some()
                })
            })
            .collect();
        if sessions.is_empty() {
            return;
        }
        let density = window.scale_factor();
        self.resize_task = Some(cx.spawn_in(window, async move |entity, async_cx| {
            async_cx
                .background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            let _ = async_cx.update(|_, app| {
                entity.update(app, |view, cx| {
                    for id in sessions {
                        let Some(slot) = view.tabs.sessions.get_mut(&id) else {
                            continue;
                        };
                        if !slot.viewer.presentation.input_ready {
                            continue;
                        }
                        if let Err(error) = slot.viewer.update_apple_density(density) {
                            slot.error = Some(error.to_string());
                            cx.notify();
                        }
                        if !slot.viewer.follow_window {
                            continue;
                        }
                        let Some((width, height)) = slot.viewer.viewport_pixels.get() else {
                            continue;
                        };
                        if slot.viewer.requested_size == Some((width, height)) {
                            continue;
                        }
                        match slot
                            .viewer
                            .command(remote_core::ClientCommand::RequestResize { width, height })
                        {
                            Ok(()) => slot.viewer.requested_size = Some((width, height)),
                            Err(error) => {
                                slot.error = Some(error.to_string());
                                cx.notify();
                            }
                        }
                    }
                })
            });
        }));
    }

    pub(super) fn route_session_key(
        &mut self,
        keystroke: &Keystroke,
        down: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if keystroke.key.eq_ignore_ascii_case("f9") && self.viewer().is_some() {
            cx.stop_propagation();
            return true;
        }
        if !self.input_is_focused(window) || down && !self.activate_viewer_input(window, cx) {
            return false;
        }
        cx.stop_propagation();
        if self
            .viewer()
            .is_some_and(|viewer| viewer.kind() == remote_core::ProtocolKind::Ssh)
        {
            if down {
                self.terminal_key(keystroke, cx);
            }
            return true;
        }

        if down
            && keystroke.key.eq_ignore_ascii_case("v")
            && (keystroke.modifiers.control || keystroke.modifiers.platform)
            && !keystroke.modifiers.alt
            && self.clipboard_sync_enabled(cx)
            && !self.send_clipboard(false, cx)
        {
            return true;
        }
        self.with_input(window, cx, |input| framebuffer_key(input, keystroke, down));
        true
    }

    pub(super) fn send_session_modifiers(
        &mut self,
        state: gpui::Modifiers,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .viewer()
            .is_some_and(|viewer| viewer.kind() == remote_core::ProtocolKind::Ssh)
        {
            return;
        }
        self.with_input(window, cx, |input| {
            input.modifiers(modifiers(state)).map(|_| ())
        });
    }

    pub(super) fn toggle_view_only(&mut self, cx: &mut Context<Self>) {
        if let Some(viewer) = self.viewer_mut() {
            viewer.view_only = !viewer.view_only;
        }
        self.release_viewer_input(cx);
        cx.notify();
    }

    pub(super) fn render_frame_surface(
        &self,
        viewer: &crate::viewer::Viewer,
        interactive: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        if viewer.kind() == remote_core::ProtocolKind::Ssh {
            return self.terminal_surface(viewer, interactive, cx);
        }
        let palette = self.palette;

        // Use the same pane bounds for the aspect-fit paint and input mapping.
        let geometry = Rc::new(RefCell::new(Vec::<Viewport>::new()));
        let set_bounds = geometry.clone();
        let desktop = viewer.presentation.facts.size;
        let fit = viewer.fit;
        let zoom = viewer.zoom;
        let remote_select = viewer
            .presentation
            .apple_displays
            .as_ref()
            .is_some_and(|layout| layout.can_select);
        let region = viewer.display.filter(|_| !remote_select).and_then(|id| {
            let (width, height) = desktop?;
            viewer.presentation.screens.iter().copied().find(|screen| {
                screen.id == id
                    && screen.width > 0
                    && screen.height > 0
                    && u32::from(screen.x) + u32::from(screen.width) <= u32::from(width)
                    && u32::from(screen.y) + u32::from(screen.height) <= u32::from(height)
            })
        });
        let cursor = viewer
            .show_remote_cursor
            .then(|| viewer.presentation.cursor.clone())
            .flatten();
        let position_from_server = viewer.presentation.cursor_position;
        let track_local = interactive && viewer.can_enable_input();
        let local_cursor = if interactive {
            viewer.local_cursor
        } else {
            LocalCursor::Standard
        };
        let repaint_cursor = track_local && cursor.is_some() || local_cursor == LocalCursor::Dot;
        let scroll_sign = if self.preference("naturalScroll", true) {
            1.
        } else {
            -1.
        };
        let dimensions = viewer.viewport_pixels.clone();
        let pan = viewer.pan_edges.then(|| viewer.pan_pointer.clone());
        let move_pan = pan.clone();
        let apple_scroll = viewer
            .presentation
            .apple_displays
            .as_ref()
            .is_some_and(|layout| layout.precise_scroll);
        let combined = viewer
            .presentation
            .apple_displays
            .as_ref()
            .filter(|layout| layout.can_select && layout.selected.is_none())
            .cloned();
        let frame = viewer
            .presentation
            .frame
            .clone()
            .zip(viewer.presentation.frame_ready);
        let paint_meter = viewer.paint_meter.clone();
        let moving = geometry.clone();
        let pressing = geometry.clone();
        let releasing = geometry.clone();
        let toolbar = interactive
            && viewer.presentation.input_ready
            && !self.preference("hideToolbar", false);
        let pane = div()
            .id("remote-surface")
            .relative()
            .flex_1()
            .min_h_0()
            .bg(rgb(0x08090c))
            .when(
                local_cursor != LocalCursor::Standard && frame.is_some(),
                |pane| pane.cursor(gpui::CursorStyle::None),
            )
            .child(
                canvas(
                    move |bounds, window, _| {
                        let scale = window.scale_factor();
                        let width = f32::from(bounds.size.width) * scale;
                        let height = f32::from(bounds.size.height) * scale;
                        dimensions.set((width >= 200. && height >= 200.).then_some((
                            width.round().min(8192.) as u16,
                            height.round().min(8192.) as u16,
                        )));
                        let origin = position(bounds.origin);
                        let size = (bounds.size.width.into(), bounds.size.height.into());
                        let pan = pan.as_ref().and_then(|pointer| pointer.get());
                        let viewports = desktop
                            .map(|desktop| {
                                if let Some(layout) = &combined {
                                    if let Some(regions) = Viewport::mixed_density(
                                        origin,
                                        size,
                                        desktop,
                                        &layout.displays,
                                        fit,
                                        zoom,
                                        pan,
                                    ) {
                                        return regions;
                                    }
                                }
                                Viewport::place_region(
                                    origin,
                                    size,
                                    desktop,
                                    region,
                                    fit,
                                    window.scale_factor(),
                                )
                                .map(|viewport| {
                                    let viewport = viewport.zoom(zoom);
                                    pan.map_or(viewport, |pointer| {
                                        viewport.pan_to(origin, size, pointer)
                                    })
                                })
                                .into_iter()
                                .collect()
                            })
                            .unwrap_or_default();
                        set_bounds.replace(viewports.clone());
                        viewports
                    },
                    move |bounds, viewports, window, _| {
                        if let Some((frame, ready)) = frame {
                            let started = Instant::now();
                            let local_position = position(window.mouse_position());
                            let mouse = if track_local
                                && window.is_window_active()
                                && bounds.contains(&window.mouse_position())
                            {
                                viewports
                                    .iter()
                                    .find_map(|viewport| viewport.project(local_position))
                            } else {
                                None
                            }
                            .or(position_from_server);
                            let mut painted = false;
                            for viewport in viewports.iter().copied() {
                                painted |= frame.paint(viewport, bounds, window);
                            }
                            if painted {
                                paint_meter
                                    .borrow_mut()
                                    .painted(ready, started, started.elapsed());
                            }
                            for viewport in viewports.iter().copied() {
                                let clip_bounds = bounds.intersect(&gpui_bounds(viewport.bounds()));
                                window.with_content_mask(
                                    Some(gpui::ContentMask {
                                        bounds: clip_bounds,
                                    }),
                                    |window| {
                                        if let Some((cursor, (x, y))) = cursor.as_ref().zip(mouse) {
                                            if !viewport.contains_remote((x, y)) {
                                                return;
                                            }
                                            let origin = (
                                                f32::from(x) - f32::from(cursor.hotspot.0),
                                                f32::from(y) - f32::from(cursor.hotspot.1),
                                            );
                                            let cursor_bounds = gpui_bounds(
                                                viewport.remote_rect(origin, cursor.size),
                                            );
                                            let _ = window.paint_image(
                                                cursor_bounds,
                                                Default::default(),
                                                cursor.image.clone(),
                                                0,
                                                false,
                                            );
                                        }
                                        if local_cursor == LocalCursor::Dot
                                            && window.is_window_active()
                                            && viewport
                                                .project(position(window.mouse_position()))
                                                .is_some()
                                        {
                                            let pointer = window.mouse_position();
                                            for (radius, color) in [(4., 0x08090c), (2., 0xf1f1f1)]
                                            {
                                                let radius = px(radius);
                                                let mut dot = gpui::fill(
                                                    gpui::Bounds::new(
                                                        pointer - gpui::point(radius, radius),
                                                        gpui::size(radius * 2., radius * 2.),
                                                    ),
                                                    rgb(color),
                                                );
                                                dot.corner_radii = radius.into();
                                                window.paint_quad(dot);
                                            }
                                        }
                                    },
                                );
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .children(
                viewer
                    .show_stats
                    .then(|| viewer.stats_overlay(palette, toolbar)),
            );
        if !interactive {
            return pane.into_any_element();
        }
        let mut pane = pane
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, window, cx| {
                    if let Some(pan) = move_pan.as_ref().filter(|_| event.pressed_button.is_none())
                    {
                        pan.set(Some(position(event.position)));
                        window.refresh();
                    }
                    if let Some(point) = project(&moving, event.position) {
                        if this.activate_viewer_input(window, cx) {
                            this.with_input(window, cx, |input| input.move_pointer(point));
                        }
                    }
                    if repaint_cursor {
                        window.refresh();
                    }
                }),
            )
            .when(repaint_cursor, |pane| {
                pane.on_hover(|_, window, _| window.refresh())
            })
            .on_any_mouse_down(cx.listener(
                move |this, event: &gpui::MouseDownEvent, window, cx| {
                    if let Some((button, point)) =
                        mouse_button(event.button).zip(project(&pressing, event.position))
                    {
                        this.focus.focus(window);
                        if this.activate_viewer_input(window, cx) {
                            this.with_input(window, cx, |input| {
                                input.button(button, true, Some(point))
                            });
                        }
                    }
                },
            ))
            .on_scroll_wheel(cx.listener(
                move |this, event: &gpui::ScrollWheelEvent, window, cx| {
                    if let Some(point) = project(&geometry, event.position) {
                        if !this.activate_viewer_input(window, cx) {
                            return;
                        }
                        this.with_input(window, cx, |input| {
                            framebuffer_scroll(input, point, event.delta, scroll_sign, apple_scroll)
                        });
                    }
                },
            ));

        for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
            let release_at = releasing.clone();
            let button_id = mouse_button(button).expect("standard button");
            pane = pane
                .on_mouse_up(
                    button,
                    cx.listener(move |this, event: &gpui::MouseUpEvent, window, cx| {
                        let point = project(&release_at, event.position);
                        this.with_input(window, cx, |input| input.button(button_id, false, point));
                    }),
                )
                .on_mouse_up_out(
                    button,
                    cx.listener(move |this, _, window, cx| {
                        this.with_input(window, cx, |input| input.button(button_id, false, None));
                    }),
                );
        }
        pane.into_any_element()
    }

    fn input_is_focused(&self, window: &Window) -> bool {
        window.is_window_active()
            && self.focus.is_focused(window)
            && self.field.is_none()
            && self.catalog.menu.is_none()
            && !self.tabs.has_context_menu()
            && self.preferences.is_none()
            && !self.about.open
            && self.editor.is_none()
            && self.credential_editor.is_none()
            && self.unlock.is_none()
            && self.files.is_none()
            && self.support.is_none()
            && self.help_form.is_none()
            && self.ssh_trust.is_none()
            && self.ssh_check.is_none()
            && !self.confirm_disconnect
            && !self.clipboard_settings
            && self.command_palette.is_none()
            && !self.connection_info
            && self
                .viewer()
                .is_some_and(crate::viewer::Viewer::can_enable_input)
    }

    pub(super) fn activate_viewer_input(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.input_is_focused(window) {
            return false;
        }
        let Some(viewer) = self.viewer_mut() else {
            return false;
        };
        if viewer.input.active() {
            return true;
        }
        match viewer.input.enable() {
            Ok(()) => true,
            Err(error) => {
                self.set_result(Err(error.into()), cx);
                false
            }
        }
    }

    fn with_input(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        send: impl FnOnce(&mut Input) -> Result<(), TrySendFailed>,
    ) {
        if !self.input_is_focused(window) {
            return;
        }
        if let Some(viewer) = self.viewer_mut() {
            if !viewer.input.active() {
                return;
            }
            if let Err(error) = send(&mut viewer.input) {
                self.set_result(Err(error.into()), cx);
            }
        }
    }

    pub(super) fn release_viewer_input(&mut self, cx: &mut Context<Self>) {
        if let Some(viewer) = self.viewer_mut() {
            if viewer.input.active() {
                let result = viewer.input.release();
                self.set_result(result.map_err(Into::into), cx);
            }
        }
    }
}

pub(super) fn framebuffer_key(
    input: &mut Input,
    keystroke: &Keystroke,
    down: bool,
) -> Result<(), TrySendFailed> {
    if down && !input.modifiers(modifiers(keystroke.modifiers))? {
        return Ok(());
    }
    let name = match keystroke.key.as_str() {
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "return" => "Enter",
        other => other,
    };
    let character = keystroke
        .key_char
        .as_deref()
        .and_then(printable)
        .or_else(|| printable(&keystroke.key));
    input.key(name, character, down)
}

pub(super) fn framebuffer_scroll(
    input: &mut Input,
    point: (u16, u16),
    delta: ScrollDelta,
    sign: f32,
    precise: bool,
) -> Result<(), TrySendFailed> {
    let (x, y) = match delta {
        ScrollDelta::Lines(delta) => {
            let (horizontal, vertical) = wheel_line_scale();
            (
                remote_input::wheel_notches(-delta.x, horizontal),
                remote_input::wheel_notches(delta.y, vertical),
            )
        }
        ScrollDelta::Pixels(delta) => (-f32::from(delta.x) / 40., f32::from(delta.y) / 40.),
    };
    if precise {
        input.apple_scroll(point, x * sign * 40., y * sign * 40.)
    } else {
        input.wheel(point, x * sign, y * sign)
    }
}

pub(super) fn position(point: Point<Pixels>) -> (f32, f32) {
    (point.x.into(), point.y.into())
}

pub(super) fn gpui_bounds(
    ((x, y), (width, height)): ((f32, f32), (f32, f32)),
) -> gpui::Bounds<Pixels> {
    gpui::Bounds {
        origin: gpui::point(px(x), px(y)),
        size: gpui::size(px(width), px(height)),
    }
}

fn project(geometry: &RefCell<Vec<Viewport>>, point: Point<Pixels>) -> Option<(u16, u16)> {
    geometry
        .borrow()
        .iter()
        .find_map(|viewport| viewport.project(position(point)))
}

pub(super) fn mouse_button(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Right),
        MouseButton::Navigate(_) => None,
    }
}

pub(super) fn modifiers(modifiers: gpui::Modifiers) -> Modifiers {
    Modifiers {
        shift: modifiers.shift,
        control: modifiers.control,
        alt: modifiers.alt,
        super_key: modifiers.platform,
    }
}

fn printable(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let first = chars.next()?;
    (!first.is_control() && chars.next().is_none()).then_some(first)
}

#[cfg(windows)]
fn wheel_line_scale() -> (u32, u32) {
    vnc_input_capture::wheel_line_scale()
}

#[cfg(not(windows))]
fn wheel_line_scale() -> (u32, u32) {
    (1, 1)
}
