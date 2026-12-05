use std::cell::Cell;

use gpui::{
    div, prelude::*, px, relative, rgb, AnyElement, Context, CursorStyle, DragMoveEvent, EmptyView,
    MouseButton, Window,
};

use crate::icons::icon;

use super::{
    catalog::matches_query,
    tabs::{Id, Target},
    view::{button, error_line},
    workspace::{Axis, Node, Pane},
    Field, Library,
};

struct DividerDrag {
    tab: Id,
    split: Id,
    index: usize,
    previous: Cell<f32>,
}

impl Library {
    pub(super) fn focused_pane(&self) -> Option<Target> {
        let tab = self.tabs.active()?;
        let pane = self.tabs.active_workspace()?.focused;
        Some(Target { tab, pane })
    }

    pub(super) fn focus_pane(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.tabs.workspaces.get(&target.tab) else {
            return;
        };
        if workspace.root.panes().all(|pane| pane.id != target.pane) {
            return;
        }
        if self.focused_pane() != Some(target) {
            self.release_viewer_input(cx);
        }
        let Some(workspace) = self.tabs.workspaces.get_mut(&target.tab) else {
            return;
        };
        workspace.focused = target.pane;
        self.select_tab(Some(target.tab), window, cx);
        self.reset_tab_focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_pane(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self.focused_pane() == Some(target);
        let Some(workspace) = self.tabs.workspaces.get_mut(&target.tab) else {
            return;
        };
        let Some(pane) = workspace.root.panes().find(|pane| pane.id == target.pane) else {
            return;
        };
        let session = pane.session;
        if !workspace.close_pane(target.pane) {
            self.close_tab(target.tab, window, cx);
            return;
        }
        if let Some(session) = session {
            self.drop_session(session, window);
        }
        if focused {
            self.reset_tab_focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn place_session(
        &mut self,
        id: Id,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.tabs.target_of(id) else {
            return;
        };
        let Some(workspace) = self.tabs.workspaces.get_mut(&target.tab) else {
            self.focus_pane(source, window, cx);
            return;
        };
        let Some(pane) = workspace.root.pane_mut(target.pane) else {
            self.focus_pane(source, window, cx);
            return;
        };
        if source == target || pane.session.is_some() {
            self.focus_pane(source, window, cx);
            return;
        }
        pane.session = Some(id);
        self.release_viewer_input(cx);
        if let Some(pane) = self
            .tabs
            .workspaces
            .get_mut(&source.tab)
            .and_then(|workspace| workspace.root.pane_mut(source.pane))
        {
            pane.session = None;
            pane.query.clear();
        }
        self.focus_pane(target, window, cx);
    }

    pub(super) fn split_pane(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        self.release_viewer_input(cx);
        if let Some(workspace) = self.tabs.active_workspace_mut() {
            if workspace.split(axis) {
                self.reset_tab_focus(window, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn cycle_pane(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.release_viewer_input(cx);
        if let Some(workspace) = self.tabs.active_workspace_mut() {
            workspace.cycle(delta);
            self.reset_tab_focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn arrange_panes(
        &mut self,
        count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.release_viewer_input(cx);
        if let Some(workspace) = self.tabs.active_workspace_mut() {
            for id in workspace.arrange(count) {
                self.drop_session(id, window);
            }
            self.reset_tab_focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn render_workspace(&self, cx: &Context<Self>) -> AnyElement {
        let Some(tab) = self.tabs.active() else {
            return div().into_any_element();
        };
        let Some(workspace) = self.tabs.workspaces.get(&tab) else {
            return div().into_any_element();
        };
        if workspace.zoomed {
            return self.render_pane(
                tab,
                workspace.focused(),
                workspace.root.panes().nth(1).is_some(),
                cx,
            );
        }
        self.render_node(tab, &workspace.root, false, cx)
    }

    fn render_node(&self, tab: Id, node: &Node, split: bool, cx: &Context<Self>) -> AnyElement {
        match node {
            Node::Pane(pane) => self.render_pane(tab, pane, split, cx),
            Node::Split { id, axis, children } => {
                let total: f32 = children.iter().map(|(weight, _)| weight).sum();
                let size = children.len();
                let split = *id;
                let axis = *axis;
                div()
                    .id(("split", split))
                    .size_full()
                    .flex()
                    .when(axis == Axis::Column, |row| row.flex_col())
                    .on_drag_move(cx.listener(
                        move |this, event: &DragMoveEvent<DividerDrag>, window, cx| {
                            let drag = event.drag(cx);
                            if drag.split != split || drag.tab != tab {
                                return;
                            }
                            let position = if axis == Axis::Row {
                                event.event.position.x
                            } else {
                                event.event.position.y
                            };
                            let span = if axis == Axis::Row {
                                event.bounds.size.width
                            } else {
                                event.bounds.size.height
                            };
                            let position = f32::from(position);
                            let previous = drag.previous.replace(position);
                            let divider = drag.index;
                            if let Some(workspace) = this.tabs.workspaces.get_mut(&tab) {
                                let usable = f32::from(span) - 5. * (size - 1) as f32;
                                if workspace.root.resize(
                                    split,
                                    divider,
                                    position - previous,
                                    usable,
                                ) {
                                    this.window_resized(window, cx);
                                    cx.notify();
                                }
                            }
                        },
                    ))
                    .children(
                        children
                            .iter()
                            .enumerate()
                            .flat_map(|(index, (weight, node))| {
                                let pane = div()
                                    .relative()
                                    .flex_basis(relative(*weight / total))
                                    .flex_shrink()
                                    .min_w_0()
                                    .min_h_0()
                                    .overflow_hidden()
                                    .child(self.render_node(tab, node, true, cx))
                                    .into_any_element();
                                let divider = (index + 1 < size).then(|| {
                                    let palette = self.palette;
                                    div()
                                        .id(("divider", index))
                                        .flex_shrink_0()
                                        .bg(rgb(palette.outline))
                                        .when(axis == Axis::Row, |d| {
                                            d.w(px(5.)).cursor(CursorStyle::ResizeLeftRight)
                                        })
                                        .when(axis == Axis::Column, |d| {
                                            d.h(px(5.)).cursor(CursorStyle::ResizeUpDown)
                                        })
                                        .hover(|d| d.bg(rgb(palette.accent)))
                                        .on_drag(
                                            DividerDrag {
                                                tab,
                                                split,
                                                index,
                                                previous: Cell::new(0.),
                                            },
                                            move |drag, _, window, cx| {
                                                let position = window.mouse_position();
                                                drag.previous.set(if axis == Axis::Row {
                                                    position.x.into()
                                                } else {
                                                    position.y.into()
                                                });
                                                cx.new(|_| EmptyView)
                                            },
                                        )
                                        .into_any_element()
                                });
                                [Some(pane), divider].into_iter().flatten()
                            }),
                    )
                    .into_any_element()
            }
        }
    }

    fn render_pane(&self, tab: Id, pane: &Pane, split: bool, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let target = Target { tab, pane: pane.id };
        let active = self.focused_pane() == Some(target);
        let session = pane.session.and_then(|id| self.tabs.sessions.get(&id));
        div()
            .id(("pane", pane.id))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .when(split, |pane| {
                pane.border_1().border_color(rgb(if active {
                    palette.accent
                } else {
                    palette.outline
                }))
            })
            .when(!active, |pane| {
                pane.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.focus_pane(target, window, cx);
                        cx.stop_propagation();
                    }),
                )
            })
            .children(session.filter(|_| split).map(|slot| {
                let viewer = &slot.viewer;
                let status_color = if viewer.presentation.closed {
                    0xef6c7b
                } else if viewer.presentation.input_ready {
                    0x5bbb87
                } else if viewer.presentation.retrying {
                    0xe7ab5a
                } else {
                    palette.accent
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(27.))
                    .flex_shrink_0()
                    .bg(rgb(palette.surface))
                    .child(div().size(px(6.)).rounded_full().bg(rgb(status_color)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(viewer.name.clone()),
                    )
                    .child(
                        super::catalog_view::icon_button(
                            palette,
                            "pane-maximize",
                            "windows",
                            false,
                        )
                        .h(px(23.))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.focus_pane(target, window, cx);
                                if let Some(workspace) = this.tabs.active_workspace_mut() {
                                    workspace.zoomed = !workspace.zoomed;
                                }
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        super::catalog_view::icon_button(palette, "pane-close", "close", false)
                            .h(px(23.))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_pane(target, window, cx)
                            })),
                    )
            }))
            .child(match session {
                Some(slot) if active => self.session_view(&slot.viewer, cx),
                Some(slot) => div()
                    .relative()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(self.render_frame_surface(&slot.viewer, false, cx))
                    .children(self.session_status(&slot.viewer, false, cx))
                    .into_any_element(),
                None => self.pane_picker(target, pane, active, cx),
            })
            .into_any_element()
    }

    fn pane_picker(
        &self,
        target: Target,
        pane: &Pane,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = self.palette;
        let query = pane.query.trim().to_lowercase();
        let sessions: Vec<_> = self
            .tabs
            .sessions
            .iter()
            .filter(|(_, slot)| {
                slot.viewer.name.to_lowercase().contains(&query)
                    || slot.viewer.endpoint.0.to_lowercase().contains(&query)
            })
            .collect();
        let hosts: Vec<_> = self
            .hosts
            .iter()
            .filter(|host| matches_query(host, &query))
            .take(50)
            .collect();
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(palette.inset))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .p_2()
                    .items_center()
                    .border_b_1()
                    .border_color(rgb(palette.outline))
                    .child(if active {
                        div().flex_1().min_w_0().child(self.field(
                            "pane-query",
                            Field::PaneQuery,
                            &pane.query,
                            "Search hosts, or type an address",
                            cx,
                        ))
                    } else {
                        div().flex_1().child("Search hosts, or type an address")
                    })
                    .child(button(palette, "close-pane", "×", false).on_click(
                        cx.listener(move |this, _, window, cx| this.close_pane(target, window, cx)),
                    )),
            )
            .child(
                div()
                    .id("pane-results")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .when(!sessions.is_empty(), |results| {
                        results.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_color(rgb(palette.secondary))
                                .child("Move a connected session here"),
                        )
                    })
                    .children(sessions.iter().map(|(&id, slot)| {
                        self.pane_choice(
                            ("move-session", id),
                            &slot.viewer.name,
                            &slot.viewer.endpoint.0,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.place_session(id, target, window, cx),
                        ))
                    }))
                    .when(!hosts.is_empty(), |results| {
                        results.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_color(rgb(palette.secondary))
                                .child("Connect"),
                        )
                    })
                    .children(hosts.iter().map(|host| {
                        let host = (*host).clone();
                        self.pane_choice(
                            gpui::SharedString::from(host.id.clone()),
                            &host.friendly_name,
                            &format!("{}:{}", host.address, host.port),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.focus_pane(target, window, cx);
                                let result = this.start_host_in(&host, Some(target), window, cx);
                                this.set_result(result, cx);
                            },
                        ))
                    }))
                    .when(hosts.is_empty() && sessions.is_empty(), |results| {
                        results.child(div().p_3().text_color(rgb(palette.secondary)).child(
                            if query.is_empty() {
                                "No saved hosts yet."
                            } else {
                                "Nothing matches. Press Enter to connect to it as an address."
                            },
                        ))
                    }),
            )
            .children(
                active
                    .then_some(self.error.as_deref())
                    .flatten()
                    .map(error_line),
            )
            .into_any_element()
    }

    fn pane_choice(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        address: &str,
    ) -> gpui::Stateful<gpui::Div> {
        let palette = self.palette;
        div()
            .id(id)
            .flex()
            .gap_2()
            .items_center()
            .px_2()
            .py_1()
            .rounded_sm()
            .cursor_pointer()
            .hover(|row| row.bg(rgb(palette.selected)))
            .child(icon("monitor", 13., palette.secondary))
            .child(div().truncate().child(label.to_owned()))
            .child(
                div()
                    .truncate()
                    .text_color(rgb(palette.secondary))
                    .child(address.to_owned()),
            )
    }

    pub(super) fn connect_from_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let Some(target) = self.focused_pane() else {
            return Ok(());
        };
        let Some(workspace) = self.tabs.active_workspace() else {
            return Ok(());
        };
        let raw = workspace.focused().query.trim().to_owned();
        if raw.is_empty() {
            return Ok(());
        }
        let query = raw.to_lowercase();
        let open_matches = self.tabs.sessions.values().any(|slot| {
            slot.viewer.name.to_lowercase().contains(&query)
                || slot.viewer.endpoint.0.to_lowercase().contains(&query)
        });
        let mut hosts = self.hosts.iter().filter(|host| matches_query(host, &query));
        if let Some(host) = hosts.next() {
            if !open_matches && hosts.next().is_none() {
                return self.start_host_in(&host.clone(), Some(target), window, cx);
            }
        }
        self.connect_address(&raw, Some(target), window, cx)
    }
}
