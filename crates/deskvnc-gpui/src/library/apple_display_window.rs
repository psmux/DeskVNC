use std::{cell::Cell, rc::Rc, sync::Arc};

use gpui::{
    canvas, div, prelude::*, px, rgb, size, AppContext, Bounds, Context, FocusHandle, MouseButton,
    Pixels, Point, WeakEntity, Window, WindowBounds, WindowOptions,
};
use remote_core::{driver::TrySendFailed, AppleCommand, ClientCommand, Rect};
use remote_input::{Input, Viewport};

use crate::frame_image::FrameImage;

use super::{
    session_input::{
        framebuffer_key, framebuffer_scroll, gpui_bounds, modifiers, mouse_button, position,
    },
    tabs::Id,
    Library,
};

pub(super) struct DisplayWindow {
    owner: Option<WeakEntity<Library>>,
    #[cfg(target_os = "macos")]
    parent: gpui::WindowHandle<Library>,
    session: Id,
    display: u32,
    input: Input,
    focus: FocusHandle,
    viewport: Rc<Cell<Option<Viewport>>>,
    last_frame: Option<Arc<FrameImage>>,
    epoch: u64,
    ready: bool,
    error: Option<String>,
}

impl Library {
    pub(super) fn has_display_windows(&self, cx: &Context<Self>) -> bool {
        let session = self.tabs.active_session_id();
        self.session_windows
            .apple_displays
            .iter()
            .any(|(id, _, handle)| Some(*id) == session && handle.read(cx).is_ok())
    }

    pub(super) fn close_display_windows(&mut self, cx: &mut Context<Self>) {
        let session = self.tabs.active_session_id();
        self.session_windows
            .apple_displays
            .retain(|(id, _, handle)| {
                if Some(*id) == session {
                    let _ = handle.update(cx, |view, window, _| {
                        view.release();
                        window.remove_window();
                    });
                    false
                } else {
                    handle.read(cx).is_ok()
                }
            });
    }

    pub(super) fn open_apple_display_windows(
        &mut self,
        parent: &Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let Some(session) = self.tabs.active_session_id() else {
            return Ok(());
        };
        let Some(viewer) = self.tabs.sessions.get(&session).map(|slot| &slot.viewer) else {
            return Ok(());
        };
        let Some(layout) = viewer
            .presentation
            .apple_displays
            .as_ref()
            .filter(|layout| layout.can_select)
        else {
            return Ok(());
        };
        if layout.selected.is_some() || viewer.display.is_some() {
            viewer.command(ClientCommand::Apple(AppleCommand::SelectDisplay(None)))?;
        }
        let displays = layout.displays.clone();
        let name = viewer.name.clone();
        if let Some(slot) = self.tabs.sessions.get_mut(&session) {
            slot.viewer.display = None;
        }
        self.update_session_view(|settings| settings.set_display(None))?;
        let owner = cx.entity();
        let bounds = Bounds::centered(
            parent.display(cx).map(|display| display.id()),
            size(px(1000.), px(700.)),
            cx,
        );
        self.session_windows
            .apple_displays
            .retain(|(_, _, entry)| entry.read(cx).is_ok());
        #[cfg(target_os = "macos")]
        let parent = parent
            .window_handle()
            .downcast::<Library>()
            .expect("session window");
        for (index, display) in displays.into_iter().enumerate() {
            if let Some((_, _, handle)) = self
                .session_windows
                .apple_displays
                .iter()
                .find(|(id, screen, _)| *id == session && *screen == display.id)
            {
                let _ = handle.update(cx, |_, window, _| crate::activate_existing_window(window));
                continue;
            }
            let input = self.tabs.sessions[&session].viewer.input.new_view();
            let title = format!("{name} · Display {}", index + 1);
            let owner = owner.clone();
            let handle = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(320.), px(240.))),
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_window_title(&title);
                    let view = cx.new(|cx| {
                        let focus = cx.focus_handle();
                        focus.focus(window);
                        cx.observe(&owner, |_, _, cx| cx.notify()).detach();
                        cx.on_blur(&focus, window, |view: &mut DisplayWindow, _, _| {
                            view.release()
                        })
                        .detach();
                        cx.observe_window_activation(
                            window,
                            |view: &mut DisplayWindow, window, _| {
                                if !window.is_window_active() {
                                    view.release();
                                }
                            },
                        )
                        .detach();
                        cx.on_release(|view: &mut DisplayWindow, _| view.release())
                            .detach();
                        DisplayWindow {
                            owner: None,
                            #[cfg(target_os = "macos")]
                            parent,
                            session,
                            display: display.id,
                            input,
                            focus,
                            viewport: Rc::new(Cell::new(None)),
                            last_frame: None,
                            epoch: 0,
                            ready: false,
                            error: None,
                        }
                    });
                    // GPUI draws the new window before releasing the parent view.
                    let owner = owner.downgrade();
                    let weak_view = view.downgrade();
                    window.defer(cx, move |_, cx| {
                        let _ = weak_view.update(cx, |view, cx| {
                            view.owner = Some(owner);
                            cx.notify();
                        });
                    });
                    view
                },
            )?;
            self.session_windows
                .apple_displays
                .push((session, display.id, handle));
        }
        Ok(())
    }
}

impl DisplayWindow {
    fn release(&mut self) {
        let _ = self.input.release();
    }

    fn point(&self, point: Point<Pixels>) -> Option<(u16, u16)> {
        self.viewport.get()?.project(position(point))
    }

    fn send(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        send: impl FnOnce(&mut Input) -> Result<(), TrySendFailed>,
    ) {
        if self.ready && window.is_window_active() && self.focus.is_focused(window) {
            let result = if self.input.active() {
                Ok(())
            } else {
                self.input.enable()
            };
            if let Err(error) = result.and_then(|()| send(&mut self.input)) {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }
}

impl Render for DisplayWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(owner) = &self.owner else {
            return div().size_full().bg(rgb(0x08090c)).into_any_element();
        };
        let owner = owner.upgrade();
        if owner
            .as_ref()
            .and_then(|owner| owner.read(cx).tabs.sessions.get(&self.session))
            .and_then(|slot| slot.viewer.presentation.apple_displays.as_ref())
            .is_none_or(|layout| {
                !layout.can_select
                    || layout.displays.len() < 2
                    || !layout
                        .displays
                        .iter()
                        .any(|display| display.id == self.display)
            })
        {
            self.release();
            window.remove_window();
        }
        let scene = owner.and_then(|owner| {
            let library = owner.read(cx);
            let viewer = &library.tabs.sessions.get(&self.session)?.viewer;
            let display_layout = viewer.presentation.apple_displays.as_ref()?;
            let frame = viewer.presentation.frame.clone()?;
            let mut display = *display_layout
                .displays
                .iter()
                .find(|display| display.id == self.display)?;
            if let Some(selected) = display_layout.selected {
                if selected != self.display {
                    return None;
                }
                display.backing = Rect::new(0, 0, frame.width, frame.height);
            }
            let scroll_sign = if library.preference("naturalScroll", true) {
                1.
            } else {
                -1.
            };
            Some((
                frame,
                display,
                viewer.remote_cursor(),
                viewer.presentation.cursor_position,
                viewer.can_enable_input(),
                viewer.presentation.input_epoch,
                display_layout.precise_scroll,
                scroll_sign,
                (viewer.fit, viewer.zoom, viewer.pan_edges),
            ))
        });
        let current = scene.as_ref().map(|(frame, ..)| frame.clone());
        if self.last_frame != current {
            if let Some(previous) = self.last_frame.take() {
                previous.drop_replaced(current.as_deref(), window);
            }
            self.last_frame = current;
        }
        let (ready, epoch, precise, sign) = scene
            .as_ref()
            .map(|(_, _, _, _, ready, epoch, precise, sign, _)| (*ready, *epoch, *precise, *sign))
            .unwrap_or((false, 0, false, 1.));
        if !ready || self.epoch != epoch {
            self.release();
        }
        self.epoch = epoch;
        self.ready = ready;
        let viewport_cell = self.viewport.clone();
        let dimensions = scene
            .as_ref()
            .map(|(frame, display, _, _, _, _, _, _, settings)| {
                ((frame.width, frame.height), *display, *settings)
            });
        let mut root = div()
            .id("apple-display-window")
            .relative()
            .size_full()
            .bg(rgb(0x08090c))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key.eq_ignore_ascii_case("f11") {
                    window.toggle_fullscreen();
                } else {
                    view.send(window, cx, |input| {
                        framebuffer_key(input, &event.keystroke, true)
                    });
                }
            }))
            .on_key_up(cx.listener(|view, event: &gpui::KeyUpEvent, window, cx| {
                if !event.keystroke.key.eq_ignore_ascii_case("f11") {
                    view.send(window, cx, |input| {
                        framebuffer_key(input, &event.keystroke, false)
                    });
                }
            }))
            .on_modifiers_changed(cx.listener(
                |view, event: &gpui::ModifiersChangedEvent, window, cx| {
                    view.send(window, cx, |input| {
                        input.modifiers(modifiers(event.modifiers)).map(|_| ())
                    });
                },
            ))
            .on_mouse_move(
                cx.listener(|view, event: &gpui::MouseMoveEvent, window, cx| {
                    if let Some(point) = view.point(event.position) {
                        view.send(window, cx, |input| input.move_pointer(point));
                    }
                    window.refresh();
                }),
            )
            .on_any_mouse_down(
                cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                    view.focus.focus(window);
                    if let Some((button, point)) =
                        mouse_button(event.button).zip(view.point(event.position))
                    {
                        view.send(window, cx, |input| input.button(button, true, Some(point)));
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(
                move |view, event: &gpui::ScrollWheelEvent, window, cx| {
                    if let Some(point) = view.point(event.position) {
                        view.send(window, cx, |input| {
                            framebuffer_scroll(input, point, event.delta, sign, precise)
                        });
                    }
                },
            ))
            .when(scene.is_none(), |root| {
                root.child(
                    div()
                        .p_3()
                        .text_color(rgb(0xe4e7ef))
                        .child("Waiting for display"),
                )
            })
            .children(
                self.error
                    .as_ref()
                    .map(|error| div().p_3().text_color(rgb(0xe4e7ef)).child(error.clone())),
            )
            .child(
                canvas(
                    move |bounds, window, _| {
                        let viewport =
                            dimensions.and_then(|(desktop, display, (fit, zoom, pan))| {
                                let origin = position(bounds.origin);
                                let size = (bounds.size.width.into(), bounds.size.height.into());
                                let viewport = Viewport::place_display(
                                    origin,
                                    size,
                                    desktop,
                                    display,
                                    fit,
                                    window.scale_factor(),
                                )?
                                .zoom(zoom);
                                Some(if pan && window.is_window_active() {
                                    viewport.pan_to(origin, size, position(window.mouse_position()))
                                } else {
                                    viewport
                                })
                            });
                        viewport_cell.set(viewport);
                        viewport
                    },
                    move |bounds, viewport, window, _| {
                        if let Some(((frame, _, cursor, server, ..), viewport)) =
                            scene.zip(viewport)
                        {
                            frame.paint(viewport, bounds, window);
                            let point = if ready && window.is_window_active() {
                                viewport.project(position(window.mouse_position()))
                            } else {
                                server
                            };
                            if let Some((cursor, (x, y))) =
                                cursor.zip(point.filter(|point| viewport.contains_remote(*point)))
                            {
                                let origin = (
                                    f32::from(x) - f32::from(cursor.hotspot.0),
                                    f32::from(y) - f32::from(cursor.hotspot.1),
                                );
                                let clip = bounds.intersect(&gpui_bounds(viewport.bounds()));
                                window.with_content_mask(
                                    Some(gpui::ContentMask { bounds: clip }),
                                    |window| {
                                        let _ = window.paint_image(
                                            gpui_bounds(viewport.remote_rect(origin, cursor.size)),
                                            Default::default(),
                                            cursor.image,
                                            0,
                                            false,
                                        );
                                    },
                                );
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
        #[cfg(target_os = "macos")]
        {
            use super::app_menu::{AppMenuAction, Command};
            root = root.on_action(cx.listener(|view, action: &AppMenuAction, _, cx| {
                if action.0 != Command::JoinDisplays {
                    cx.propagate();
                    return;
                }
                let session = view.session;
                let parent = view.parent;
                // Close this window after GPUI finishes dispatching its menu action.
                gpui::App::defer(cx, move |app| {
                    let _ = parent.update(app, |library, window, cx| {
                        if let Some(target) = library.tabs.target_of(session) {
                            library.focus_pane(target, window, cx);
                            library.run_menu(Command::JoinDisplays, window, cx);
                            crate::activate_existing_window(window);
                        }
                    });
                });
            }));
        }
        for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
            let remote = mouse_button(button).expect("standard button");
            root = root
                .on_mouse_up(
                    button,
                    cx.listener(move |view, event: &gpui::MouseUpEvent, window, cx| {
                        let point = view.point(event.position);
                        view.send(window, cx, |input| input.button(remote, false, point));
                    }),
                )
                .on_mouse_up_out(
                    button,
                    cx.listener(move |view, _, window, cx| {
                        view.send(window, cx, |input| input.button(remote, false, None));
                    }),
                );
        }
        root.into_any_element()
    }
}
