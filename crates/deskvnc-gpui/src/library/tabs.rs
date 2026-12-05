use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{div, prelude::*, px, rgb, AnyElement, Context, CursorStyle, MouseButton, Task, Window};
use remote_core::credentials::CredentialKind;
use vnc_store::HostProfile;

use crate::{icons::icon, viewer::Viewer};

use super::{catalog_view::menu_panel, workspace::Workspace, Field, Library};

pub(super) type Id = u64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Target {
    pub tab: Id,
    pub pane: Id,
}

pub(super) fn next_id() -> Id {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
pub(super) struct CredentialForm {
    pub username: String,
    pub domain: String,
    pub password: String,
    pub remember: bool,
}

pub(super) enum Origin {
    Saved(String),
    Quick,
    Unsaved,
}

impl Origin {
    pub fn profile_id(&self) -> Option<&str> {
        match self {
            Self::Saved(id) => Some(id),
            Self::Quick | Self::Unsaved => None,
        }
    }
}

pub(super) struct SessionSlot {
    pub viewer: Viewer,
    pub credentials: CredentialForm,
    pub error: Option<String>,
    pub connecting_host: Option<String>,
    pub pending_quick_host: bool,
    pub thumbnail: Option<Task<()>>,
    pub _updates: Task<()>,
}

#[derive(Default)]
pub(super) struct SessionTabs {
    pub sessions: BTreeMap<Id, SessionSlot>,
    order: Vec<Id>,
    pub workspaces: BTreeMap<Id, Workspace>,
    active: Option<Id>,
    menu: Option<TabMenu>,
    scroll: gpui::ScrollHandle,
}

struct TabMenu {
    id: Option<Id>,
    position: gpui::Point<gpui::Pixels>,
}

struct TabDrag(Id);

#[derive(Clone, Copy)]
enum CloseScope {
    This,
    Others,
    Left,
    Right,
    All,
}

impl SessionTabs {
    pub(super) fn has_context_menu(&self) -> bool {
        self.menu.is_some()
    }
    pub fn active(&self) -> Option<Id> {
        self.active
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn active_workspace(&self) -> Option<&Workspace> {
        self.workspaces.get(&self.active?)
    }

    pub fn active_workspace_mut(&mut self) -> Option<&mut Workspace> {
        self.workspaces.get_mut(&self.active?)
    }

    pub fn active_session_id(&self) -> Option<Id> {
        self.active_workspace()?.focused().session
    }

    pub fn target_of(&self, id: Id) -> Option<Target> {
        self.workspaces.iter().find_map(|(&tab, workspace)| {
            workspace
                .root
                .panes()
                .find(|pane| pane.session == Some(id))
                .map(|pane| Target { tab, pane: pane.id })
        })
    }

    pub fn open(&mut self, id: Id, session: SessionSlot, target: Option<Target>) -> Target {
        self.sessions.insert(id, session);
        if let Some(target) = target {
            if let Some(pane) = self
                .workspaces
                .get_mut(&target.tab)
                .and_then(|workspace| workspace.root.pane_mut(target.pane))
            {
                if pane.session.is_none() {
                    pane.session = Some(id);
                    return target;
                }
            }
        }
        let workspace = Workspace::new(id);
        let pane = workspace.focused;
        self.workspaces.insert(id, workspace);
        self.order.push(id);
        Target { tab: id, pane }
    }
    pub fn open_grid(&mut self, count: usize) -> (Id, Vec<Target>) {
        let mut workspace = Workspace::from_session(None);
        workspace.arrange(count);
        self.open_workspace(workspace)
    }

    pub fn open_workspace(&mut self, workspace: Workspace) -> (Id, Vec<Target>) {
        let tab = next_id();
        let targets = workspace
            .root
            .panes()
            .map(|pane| Target { tab, pane: pane.id })
            .collect();
        self.workspaces.insert(tab, workspace);
        self.order.push(tab);
        (tab, targets)
    }

    fn relative(&self, delta: isize) -> Option<Id> {
        let current = self
            .active
            .and_then(|id| self.order.iter().position(|other| *other == id));
        let current = current.map_or(0, |index| index as isize + 1);
        let next = (current + delta).rem_euclid(self.order.len() as isize + 1);
        (next > 0).then(|| self.order[next as usize - 1])
    }

    fn closing(&self, target: Option<Id>, scope: CloseScope) -> Vec<Id> {
        let target = target.and_then(|id| self.order.iter().position(|other| *other == id));
        self.order
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(index, id)| {
                let close = match scope {
                    CloseScope::This => target == Some(index),
                    CloseScope::Others => target.is_some_and(|target| target != index),
                    CloseScope::Left => target.is_some_and(|target| target > index),
                    CloseScope::Right => target.is_some_and(|target| target < index),
                    CloseScope::All => true,
                };
                close.then_some(id)
            })
            .collect()
    }
}

impl Library {
    pub(super) fn active_session(&self) -> Option<&SessionSlot> {
        self.tabs.sessions.get(&self.tabs.active_session_id()?)
    }

    pub(super) fn active_session_mut(&mut self) -> Option<&mut SessionSlot> {
        self.tabs.sessions.get_mut(&self.tabs.active_session_id()?)
    }

    pub(super) fn viewer(&self) -> Option<&Viewer> {
        self.active_session().map(|session| &session.viewer)
    }

    pub(super) fn viewer_mut(&mut self) -> Option<&mut Viewer> {
        self.active_session_mut().map(|session| &mut session.viewer)
    }

    pub(super) fn select_tab(
        &mut self,
        id: Option<Id>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id.is_some_and(|id| !self.tabs.workspaces.contains_key(&id)) {
            return;
        }
        self.tabs.menu = None;
        if self.tabs.active != id {
            self.release_viewer_input(cx);
            self.tabs.active = id;
            self.dismiss_editor(cx);
            self.reset_tab_focus(window, cx);
            let scroll = self.tabs.scroll.clone();
            let index = id.and_then(|id| self.tabs.order.iter().position(|other| *other == id));
            window.on_next_frame(move |_, _| {
                scroll.scroll_to_item(index.map_or(0, |index| index + 1))
            });
        }
        cx.notify();
    }

    pub(super) fn reset_tab_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.connection_info = false;
        self.track_reconnect_status(window, cx);
        self.field = None;
        self.text_history = super::input::TextHistory::default();
        let field = self.active_session().and_then(|slot| {
            let request = slot.viewer.credential_prompt.pending()?;
            Some(if request.kind == CredentialKind::UsernameAndPassword {
                Field::Username
            } else {
                Field::Password
            })
        });
        let picker = self
            .tabs
            .active_workspace()
            .is_some_and(|workspace| workspace.focused().session.is_none());
        if picker {
            self.select(Field::PaneQuery, window, cx);
        } else if let Some(field) = field {
            self.select(field, window, cx);
        } else {
            self.focus.focus(window);
            self.activate_viewer_input(window, cx);
        }
    }

    pub(super) fn select_relative_tab(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab(self.tabs.relative(delta), window, cx);
    }

    pub(super) fn close_tab(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tabs(&[id], window, cx);
    }

    fn close_tabs(&mut self, ids: &[Id], window: &mut Window, cx: &mut Context<Self>) {
        let active = self.tabs.active;
        if let Some(active) = active.filter(|active| ids.contains(active)) {
            if let Some(index) = self.tabs.order.iter().position(|&id| id == active) {
                let next = self.tabs.order[index + 1..]
                    .iter()
                    .chain(self.tabs.order[..index].iter().rev())
                    .find(|id| !ids.contains(id));
                self.select_tab(next.copied(), window, cx);
            }
        }
        self.tabs.order.retain(|id| !ids.contains(id));
        for id in ids {
            if let Some(workspace) = self.tabs.workspaces.remove(id) {
                for session in workspace.root.panes().filter_map(|pane| pane.session) {
                    self.drop_session(session, window);
                }
            }
        }
        self.tabs.menu = None;
        cx.notify();
    }

    pub(super) fn drop_session(&mut self, id: Id, window: &mut Window) {
        if let Some(mut slot) = self.tabs.sessions.remove(&id) {
            if let Some(image) = slot.viewer.presentation.frame.take() {
                let _ = window.drop_image(image);
            }
            if let Some(cursor) = slot.viewer.presentation.cursor.take() {
                let _ = window.drop_image(cursor.image);
            }
        }
    }

    pub(super) fn tab_titles(&self) -> impl Iterator<Item = (Id, &str)> {
        self.tabs.order.iter().map(|&id| {
            let title = self
                .tab_session(id)
                .and_then(|session| self.tabs.sessions.get(&session))
                .map_or("Empty pane", |slot| slot.viewer.name.as_str());
            (id, title)
        })
    }

    pub(super) fn select_numbered_tab(
        &mut self,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tabs.order.is_empty() {
            return false;
        }
        if number == 1 {
            self.select_tab(None, window, cx);
            return true;
        }
        if let Some(&id) = self.tabs.order.get(number - 2) {
            self.select_tab(Some(id), window, cx);
            return true;
        }
        false
    }

    fn tab_session(&self, id: Id) -> Option<Id> {
        let workspace = self.tabs.workspaces.get(&id)?;
        workspace
            .focused()
            .session
            .or_else(|| workspace.root.panes().find_map(|pane| pane.session))
    }

    fn move_tab(&mut self, from: Id, to: Id, window: &mut Window, cx: &mut Context<Self>) {
        if from == to {
            return;
        }
        let Some(source) = self.tabs.order.iter().position(|tab| *tab == from) else {
            return;
        };
        let Some(destination) = self.tabs.order.iter().position(|tab| *tab == to) else {
            return;
        };
        self.tabs.order.remove(source);
        self.tabs.order.insert(destination, from);
        self.select_tab(Some(from), window, cx);
    }

    pub(super) fn render_tabs(&self, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        div()
            .id("workspace-tabs")
            .flex()
            .h(px(34.))
            .flex_shrink_0()
            .gap_1()
            .px_2()
            .pt(px(5.))
            .overflow_x_scroll()
            .track_scroll(&self.tabs.scroll)
            .border_b_1()
            .border_color(rgb(palette.outline))
            .bg(rgb(palette.inset))
            .on_scroll_wheel(cx.listener(|this, event: &gpui::ScrollWheelEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(28.));
                if delta.y.abs() > delta.x.abs() {
                    let scroll = &this.tabs.scroll;
                    let mut offset = scroll.offset();
                    offset.x = (offset.x + delta.y).clamp(-scroll.max_offset().width, px(0.));
                    scroll.set_offset(offset);
                    cx.stop_propagation();
                }
            }))
            .child(self.tab(None, "Library", None, cx))
            .children(self.tabs.order.iter().map(|id| {
                let Some(viewer) = self
                    .tab_session(*id)
                    .and_then(|session| self.tabs.sessions.get(&session))
                    .map(|slot| &slot.viewer)
                else {
                    return self.tab(Some(*id), "Empty pane", Some(palette.secondary), cx);
                };
                let status_color = if viewer.presentation.closed {
                    0xef6c7b
                } else if viewer.presentation.input_ready {
                    0x5bbb87
                } else if viewer.presentation.retrying {
                    0xe7ab5a
                } else {
                    palette.accent
                };
                self.tab(Some(*id), &viewer.name, Some(status_color), cx)
            }))
            .into_any_element()
    }

    fn tab(
        &self,
        id: Option<Id>,
        title: &str,
        status_color: Option<u32>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = self.palette;
        let active = self.tabs.active == id;
        div()
            .id(("workspace-tab", id.unwrap_or(0)))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .px(px(9.))
            .rounded_t_md()
            .cursor_pointer()
            .bg(rgb(if active {
                palette.surface
            } else {
                palette.inset
            }))
            .text_color(rgb(if active {
                palette.primary
            } else {
                palette.secondary
            }))
            .hover(|style| style.bg(rgb(palette.surface)))
            .child(match status_color {
                Some(color) => div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(color))
                    .into_any_element(),
                None => icon("grid", 13., palette.secondary).into_any_element(),
            })
            .child(div().max_w(px(190.)).truncate().child(title.to_owned()))
            .when_some(id, |tab, id| {
                tab.on_drag(TabDrag(id), |_, _, _, cx| cx.new(|_| gpui::EmptyView))
                    .on_drop(cx.listener(move |this, drag: &TabDrag, window, cx| {
                        this.move_tab(drag.0, id, window, cx);
                    }))
                    .child(
                        div()
                            .id("close-tab")
                            .p(px(2.))
                            .rounded_sm()
                            .hover(|style| style.bg(rgb(palette.selected)))
                            .child(icon("close", 12., palette.secondary))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(id, window, cx);
                            })),
                    )
                    .on_mouse_up(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| this.close_tab(id, window, cx)),
                    )
            })
            .on_click(cx.listener(move |this, _, window, cx| this.select_tab(id, window, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.release_viewer_input(cx);
                    this.tabs.menu = Some(TabMenu {
                        id,
                        position: event.position,
                    });
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    pub(super) fn tab_context_menu(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.tabs.menu.as_ref()?;
        let id = menu.id;
        let palette = self.palette;
        let scope_items = [
            ("Close tab", CloseScope::This),
            ("Close other tabs", CloseScope::Others),
            ("Close tabs to the left", CloseScope::Left),
            ("Close tabs to the right", CloseScope::Right),
            ("Close all tabs", CloseScope::All),
        ];
        let label = id
            .and_then(|id| self.tab_session(id))
            .and_then(|id| self.tabs.sessions.get(&id))
            .filter(|slot| {
                slot.viewer.kind() != remote_core::ProtocolKind::Boundary
                    || !slot.viewer.endpoint.0.starts_with("boundary-")
            })
            .map(|slot| {
                if slot
                    .viewer
                    .profile_id
                    .as_ref()
                    .is_some_and(|id| self.hosts.iter().any(|host| &host.id == id))
                {
                    "Edit saved host"
                } else {
                    "Add to saved hosts"
                }
            });
        let position = menu.position;
        let group = id
            .and_then(|id| self.tabs.workspaces.get(&id))
            .and_then(|workspace| workspace.group.as_ref());
        let bounds = window.viewport_size();
        Some(
            gpui::deferred(
                menu_panel(palette)
                    .w(px(177.))
                    .left(position.x.min((bounds.width - px(182.)).max(px(0.))))
                    .top(position.y.min(
                        (bounds.height - px(if id.is_some() { 174. } else { 35. })).max(px(0.)),
                    ))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.tabs.menu = None;
                        cx.notify();
                    }))
                    .when_some(id.zip(label), |menu, (id, label)| {
                        menu.child(
                            super::catalog_view::menu_item(palette, label, label).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.edit_tab_host(id, window, cx)
                                }),
                            ),
                        )
                    })
                    .when_some(id.filter(|_| group.is_some()), |menu, id| {
                        menu.child(
                            super::catalog_view::menu_item(
                                palette,
                                "save-grid-layout",
                                "Save layout to group",
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let result = this.save_group_layout(id, cx);
                                    this.tabs.menu = None;
                                    this.set_result(result, cx);
                                },
                            )),
                        )
                    })
                    .children(scope_items.into_iter().filter_map(|(label, scope)| {
                        if id.is_none() && !matches!(scope, CloseScope::All) {
                            return None;
                        }
                        let closing = self.tabs.closing(id, scope);
                        Some(
                            super::catalog_view::menu_item(palette, label, label)
                                .when(closing.is_empty(), |row| {
                                    row.text_color(rgb(palette.secondary))
                                        .cursor(CursorStyle::Arrow)
                                })
                                .when(!closing.is_empty(), |row| {
                                    row.on_click(cx.listener(move |this, _, window, cx| {
                                        this.close_tabs(&closing, window, cx);
                                    }))
                                }),
                        )
                    })),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    pub(super) fn dismiss_tab_menu(&mut self) -> bool {
        self.tabs.menu.take().is_some()
    }

    fn edit_tab_host(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.tab_session(id) else {
            return;
        };
        let Some(slot) = self.tabs.sessions.get(&id) else {
            return;
        };
        let viewer = &slot.viewer;
        if viewer.kind() == remote_core::ProtocolKind::Boundary
            && viewer.endpoint.0.starts_with("boundary-")
        {
            return;
        }
        let existing = viewer
            .profile_id
            .as_ref()
            .and_then(|id| self.hosts.iter().find(|host| &host.id == id))
            .cloned();
        let draft = HostProfile {
            friendly_name: viewer.name.clone(),
            address: viewer.endpoint.0.clone(),
            port: viewer.endpoint.1,
            protocol: viewer.kind().as_str().to_owned(),
            ..HostProfile::default()
        };
        let user = viewer.ssh_user.clone();
        self.select_tab(None, window, cx);
        match existing {
            Some(profile) => self.edit_host(Some(profile), window, cx),
            None => self.open_editor(draft, false, window, cx),
        }
        if let Some(editor) = &mut self.editor {
            editor.session = Some(id);
            if let Some(user) = user {
                editor.login.username = user;
            }
        }
    }
}
