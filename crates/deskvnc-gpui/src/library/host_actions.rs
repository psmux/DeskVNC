use std::collections::BTreeSet;

use gpui::{div, prelude::*, px, rgb, AnyElement, Context, Pixels, Point, Window};
use vnc_store::HostProfile;

use super::{catalog_view::menu_panel, overlays::NoticeKind, view::button, Library};

#[derive(Default)]
pub(super) struct HostSelection {
    pub selected: BTreeSet<String>,
    anchor: Option<String>,
    pub(crate) menu: Option<ContextMenu>,
}

pub(crate) struct ContextMenu {
    target: SelectionTarget,
    position: Point<Pixels>,
}

enum SelectionTarget {
    Host(String),
    Group(String),
}

#[derive(Clone)]
enum HostAction {
    Connect(HostProfile),
    Edit(HostProfile),
    Favorite(String),
    Duplicate(HostProfile),
    Wake(HostProfile),
    ReloadThumbnail(String),
    ForgetKey(HostProfile),
    Delete(Vec<String>),
    Group(Vec<String>, Option<String>),
    Tag(Vec<String>, String),
    GroupGrid(String),
    ForgetGrid(String),
}

struct MenuRow {
    label: String,
    action: Option<HostAction>,
    danger: bool,
}

impl MenuRow {
    fn new(label: impl Into<String>, action: HostAction) -> Self {
        Self {
            label: label.into(),
            action: Some(action),
            danger: false,
        }
    }

    fn disabled(mut self, disabled: bool) -> Self {
        if disabled {
            self.action = None;
        }
        self
    }

    fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

impl Library {
    pub(super) fn select_host(
        &mut self,
        id: &str,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        self.field = None;
        self.catalog.menu = None;
        self.host_selection.menu = None;
        let extend = modifiers.shift;
        let toggle = modifiers.control || modifiers.platform;
        if extend {
            let visible = self.catalog.hosts(&self.hosts, &self.search);
            let index = visible.iter().position(|host| host.id == id);
            let anchor = self
                .host_selection
                .anchor
                .as_ref()
                .and_then(|id| visible.iter().position(|host| &host.id == id));
            if let Some((index, anchor)) = index.zip(anchor) {
                if !toggle {
                    self.host_selection.selected.clear();
                }
                self.host_selection.selected.extend(
                    visible[index.min(anchor)..=index.max(anchor)]
                        .iter()
                        .map(|host| host.id.clone()),
                );
                cx.notify();
                return;
            }
        }
        if toggle {
            if !self.host_selection.selected.remove(id) {
                self.host_selection.selected.insert(id.to_owned());
            }
        } else {
            self.host_selection.selected.clear();
            self.host_selection.selected.insert(id.to_owned());
        }
        self.host_selection.anchor = Some(id.to_owned());
        cx.notify();
    }

    pub(super) fn select_visible_hosts(&mut self, cx: &mut Context<Self>) {
        self.host_selection.selected = self
            .catalog
            .hosts(&self.hosts, &self.search)
            .into_iter()
            .map(|host| host.id.clone())
            .collect();
        cx.notify();
    }

    pub(super) fn clear_host_selection(&mut self, cx: &mut Context<Self>) {
        self.host_selection.selected.clear();
        self.host_selection.anchor = None;
        self.host_selection.menu = None;
        cx.notify();
    }

    pub(super) fn open_host_context(
        &mut self,
        id: String,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.field = None;
        self.catalog.menu = None;
        self.host_selection.menu = Some(ContextMenu {
            target: SelectionTarget::Host(id),
            position,
        });
        cx.notify();
    }

    pub(super) fn open_group_context(
        &mut self,
        id: String,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.field = None;
        self.catalog.menu = None;
        self.host_selection.menu = Some(ContextMenu {
            target: SelectionTarget::Group(id),
            position,
        });
        cx.notify();
    }

    fn host_menu_rows(&self, host: &HostProfile) -> Vec<MenuRow> {
        let id = host.id.clone();
        vec![
            MenuRow::new("Connect", HostAction::Connect(host.clone())),
            MenuRow::new("Edit…", HostAction::Edit(host.clone())),
            MenuRow::new(
                if self.catalog.favorites.contains(&id) {
                    "Remove from Favorites"
                } else {
                    "Add to Favorites"
                },
                HostAction::Favorite(id.clone()),
            ),
            MenuRow::new("Duplicate", HostAction::Duplicate(host.clone())),
            MenuRow::new("Wake (Wake-on-LAN)", HostAction::Wake(host.clone()))
                .disabled(host.wol_mac.is_none()),
            MenuRow::new("Reload thumbnail", HostAction::ReloadThumbnail(id.clone())),
            MenuRow::new("Forget saved key…", HostAction::ForgetKey(host.clone())),
            MenuRow::new("Delete…", HostAction::Delete(vec![id])).danger(),
        ]
    }

    fn selection_menu_rows(&self, ids: &[String]) -> Vec<MenuRow> {
        let grouped = self
            .hosts
            .iter()
            .any(|host| ids.contains(&host.id) && host.group_id.is_some());
        let mut rows = vec![MenuRow::new(
            format!("Remove {} hosts from their group", ids.len()),
            HostAction::Group(ids.to_vec(), None),
        )
        .disabled(!grouped)];
        rows.extend(self.catalog.groups.iter().map(|group| {
            MenuRow::new(
                format!("Move to {}", group.name),
                HostAction::Group(ids.to_vec(), Some(group.id.clone())),
            )
        }));
        rows.extend(self.catalog.tags.iter().map(|tag| {
            MenuRow::new(
                format!("Tag with {}", tag.name),
                HostAction::Tag(ids.to_vec(), tag.id.clone()),
            )
        }));
        rows.push(
            MenuRow::new(
                format!("Delete {} hosts…", ids.len()),
                HostAction::Delete(ids.to_vec()),
            )
            .danger(),
        );
        rows
    }

    pub(super) fn selection_context(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.host_selection.menu.as_ref()?;
        let palette = self.palette;
        let rows = match &menu.target {
            SelectionTarget::Host(id)
                if self.host_selection.selected.len() > 1
                    && self.host_selection.selected.contains(id) =>
            {
                self.selection_menu_rows(
                    &self
                        .host_selection
                        .selected
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>(),
                )
            }
            SelectionTarget::Host(id) => {
                self.host_menu_rows(self.hosts.iter().find(|host| &host.id == id)?)
            }
            SelectionTarget::Group(id) => {
                let saved = self.group_arrangement(id).is_some();
                let mut actions = vec![MenuRow::new(
                    if saved {
                        "Open as grid (saved layout)"
                    } else {
                        "Open as grid"
                    },
                    HostAction::GroupGrid(id.clone()),
                )];
                if saved {
                    actions.push(MenuRow::new(
                        "Forget saved layout",
                        HostAction::ForgetGrid(id.clone()),
                    ));
                }
                actions
            }
        };
        let size = window.viewport_size();
        let height = (rows.len() as f32 * 25. + 10.).min(355.);
        Some(
            gpui::deferred(
                menu_panel(palette)
                    .w(px(235.))
                    .left(menu.position.x.min((size.width - px(238.)).max(px(0.))))
                    .top(
                        menu.position
                            .y
                            .min((size.height - px(height + 3.)).max(px(0.))),
                    )
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.host_selection.menu = None;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id("host-context-rows")
                            .max_h(px(345.))
                            .overflow_y_scroll()
                            .children(rows.into_iter().enumerate().map(|(index, row)| {
                                div()
                                    .id(("host-menu-row", index))
                                    .px_2()
                                    .py_1()
                                    .rounded_sm()
                                    .child(row.label)
                                    .text_color(rgb(if row.action.is_none() {
                                        palette.secondary
                                    } else if row.danger {
                                        0xff858d
                                    } else {
                                        palette.primary
                                    }))
                                    .when_some(row.action, |row, action| {
                                        row.cursor_pointer()
                                            .hover(|row| row.bg(rgb(palette.selected)))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.run_host_action(action.clone(), window, cx)
                                            }))
                                    })
                            })),
                    ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    pub(super) fn selection_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let count = self.host_selection.selected.len();
        let palette = self.palette;
        let ids = self
            .host_selection
            .selected
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        (count > 1).then(|| {
            div()
                .absolute()
                .bottom(px(14.))
                .left(px(14.))
                .right(px(14.))
                .flex()
                .gap_2()
                .items_center()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(palette.outline))
                .bg(rgb(palette.surface))
                .shadow_lg()
                .occlude()
                .child(format!("{count} hosts selected"))
                .child(div().flex_1())
                .child(
                    button(palette, "selection-actions", "Move or tag…", false).on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                            if let Some(id) = ids.first() {
                                this.open_host_context(id.clone(), event.position(), cx);
                            }
                        }),
                    ),
                )
                .child(
                    button(palette, "clear-selection", "Clear", false)
                        .on_click(cx.listener(|this, _, _, cx| this.clear_host_selection(cx))),
                )
                .into_any_element()
        })
    }

    fn run_host_action(&mut self, action: HostAction, window: &mut Window, cx: &mut Context<Self>) {
        self.host_selection.menu = None;
        let result = match action {
            HostAction::Connect(host) => self.start_host(&host, window, cx),
            HostAction::Edit(host) => {
                self.edit_host(Some(host), window, cx);
                Ok(())
            }
            HostAction::Favorite(id) => {
                self.toggle_favorite(&id, cx);
                return;
            }
            HostAction::Duplicate(mut host) => {
                host.id = uuid::Uuid::new_v4().to_string();
                host.friendly_name.push_str(" copy");
                host.has_password = false;
                host.thumbnail_at = None;
                self.store
                    .save_host(&host)
                    .map(|_| self.refresh_host(host))
                    .map_err(Into::into)
            }
            HostAction::Wake(host) => {
                self.wake_host(host, cx);
                Ok(())
            }
            HostAction::ReloadThumbnail(id) => {
                let source = gpui::ImageSource::from(self.store.thumbnail_path(&id));
                source.remove_asset(cx);
                Ok(())
            }
            HostAction::ForgetKey(host) => {
                let result: anyhow::Result<()> = (|| {
                    use remote_core::ProtocolKind;
                    let keys = cx.global::<crate::ssh_host_keys::Keys>();
                    if host.protocol_kind() == Some(ProtocolKind::Ssh) {
                        keys.forget(&self.store, &host.address, host.port)?;
                    } else {
                        let tunnel = vnc_store::TunnelSettings::parse(host.ssh_tunnel.as_deref())?;
                        self.store.delete_cert_pins(&host.address, host.port)?;
                        if let Some(tunnel) = tunnel.filter(|tunnel| tunnel.enabled) {
                            let address = tunnel.host.trim();
                            keys.forget(
                                &self.store,
                                if address.is_empty() {
                                    &host.address
                                } else {
                                    address
                                },
                                tunnel.port,
                            )?;
                        }
                    }
                    Ok(())
                })();
                result.map(|_| {
                    self.show_notice(NoticeKind::Success, format!("Forgot the saved key for {}. You will be asked to verify it on the next connection.", host.friendly_name), false, cx);
                })
            }
            HostAction::Delete(ids) => {
                self.delete_selection(ids, cx);
                Ok(())
            }
            HostAction::Group(ids, group) => self
                .store
                .set_hosts_group(&ids, group.as_deref())
                .and_then(|_| self.store.list_hosts())
                .map(|hosts| {
                    self.hosts = hosts;
                    self.clear_host_selection(cx);
                })
                .map_err(Into::into),
            HostAction::Tag(ids, tag) => self
                .store
                .add_tag_to_hosts(&ids, &tag)
                .and_then(|_| self.store.list_hosts())
                .map(|hosts| {
                    self.hosts = hosts;
                    self.clear_host_selection(cx);
                })
                .map_err(Into::into),
            HostAction::GroupGrid(group) => self.open_group_grid(&group, window, cx),
            HostAction::ForgetGrid(group) => self
                .store
                .set_setting(&Self::group_layout_key(&group), "")
                .map_err(Into::into),
        };
        self.set_result(result, cx);
    }

    fn open_group_grid(
        &mut self,
        group: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let mut hosts: Vec<_> = self
            .hosts
            .iter()
            .filter(|host| self.catalog.in_group(host, group))
            .collect();
        self.catalog.sort_hosts(&mut hosts);
        let hosts: Vec<_> = hosts.into_iter().cloned().collect();
        anyhow::ensure!(!hosts.is_empty(), "No hosts in this group.");
        let (tab, placements) = if let Some(arrangement) = self.group_arrangement(group) {
            let (workspace, places) = arrangement.restore(group.to_owned())?;
            let (tab, _) = self.tabs.open_workspace(workspace);
            let count = places.len();
            let placements: Vec<_> = places
                .into_iter()
                .filter_map(|(pane, id)| {
                    hosts
                        .iter()
                        .find(|host| host.id == id)
                        .map(|host| (host, super::tabs::Target { tab, pane }))
                })
                .collect();
            if placements.len() != count || placements.len() != hosts.len() {
                self.show_notice(
                    NoticeKind::Warning,
                    "Group membership changed. Opened the computers that still match the layout.",
                    false,
                    cx,
                );
            }
            (tab, placements)
        } else {
            let (tab, targets) = self.tabs.open_grid(hosts.len());
            if let Some(workspace) = self.tabs.workspaces.get_mut(&tab) {
                workspace.group = Some(group.to_owned());
            }
            (tab, hosts.iter().zip(targets).collect())
        };
        self.select_tab(Some(tab), window, cx);
        let mut error = None;
        for (host, target) in placements {
            if let Err(failure) = self.start_host_in(host, Some(target), window, cx) {
                error = Some(failure);
            }
        }
        error.map_or(Ok(()), Err)
    }

    fn group_layout_key(group: &str) -> String {
        format!("group-layout-{group}")
    }

    fn group_arrangement(&self, group: &str) -> Option<super::workspace::Arrangement> {
        let raw = self
            .store
            .get_setting(&Self::group_layout_key(group))
            .ok()
            .flatten()?;
        serde_json::from_str(&raw).ok()
    }

    pub(super) fn save_group_layout(
        &mut self,
        tab: super::tabs::Id,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let workspace = self
            .tabs
            .workspaces
            .get(&tab)
            .ok_or_else(|| anyhow::anyhow!("The tab was closed."))?;
        let group = workspace
            .group
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("Open the group as a grid first."))?;
        let arrangement = super::workspace::Arrangement::from_workspace(workspace, |id| {
            self.tabs.sessions.get(&id)?.viewer.profile_id.clone()
        });
        self.store.set_setting(
            &Self::group_layout_key(group),
            &serde_json::to_string(&arrangement)?,
        )?;
        self.show_notice(
            NoticeKind::Success,
            "Saved this layout to its group.",
            false,
            cx,
        );
        Ok(())
    }

    pub(super) fn wake_host(&self, host: HostProfile, cx: &mut Context<Self>) {
        let Some(mac) = host.wol_mac else { return };
        let broadcast = host.wol_broadcast.and_then(|b| b.parse().ok());
        let address = host.address.parse().ok();
        let wake = self
            .runtime
            .spawn(async move { vnc_discovery::wake_on_lan(&mac, broadcast, address).await });
        cx.spawn(async move |entity, cx| {
            let outcome = wake.await;
            let _ = entity.update(cx, |this, cx| {
                let (kind, message) = match outcome {
                    Ok(Ok(())) => (
                        NoticeKind::Success,
                        format!("Magic packet sent to {}", host.friendly_name),
                    ),
                    Ok(Err(error)) => (
                        NoticeKind::Error,
                        format!("Could not wake {}: {error}", host.friendly_name),
                    ),
                    Err(error) => (
                        NoticeKind::Error,
                        format!("Could not wake {}: {error}", host.friendly_name),
                    ),
                };
                this.show_notice(kind, message, false, cx);
            });
        })
        .detach();
    }

    pub(super) fn selected_host(&self) -> Option<&HostProfile> {
        let selection = &self.host_selection.selected;
        if selection.len() != 1 {
            return None;
        }
        self.hosts.iter().find(|host| selection.contains(&host.id))
    }

    pub(super) fn delete_selection(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let hosts: Vec<_> = self
            .hosts
            .iter()
            .filter(|host| ids.contains(&host.id))
            .cloned()
            .collect();
        if hosts.is_empty() {
            return;
        }
        self.clear_host_selection(cx);
        let store = self.store.clone();
        let credentials = self.credential_store.clone();
        cx.spawn(async move |entity, cx| {
            let (removed, retained, errors) = cx
                .background_executor()
                .spawn(async move {
                    let mut removed = Vec::new();
                    let mut retained = Vec::new();
                    let mut errors = Vec::new();
                    for mut host in hosts {
                        let result = store.delete_host(&host.id);
                        if let Err(error) = &result {
                            errors.push(error.to_string());
                        }
                        if result.is_err() && !matches!(store.get_host(&host.id), Ok(None)) {
                            retained.push(host);
                            continue;
                        }
                        if let Err(error) = credentials.delete(&host.id) {
                            errors.push(error.to_string());
                        }
                        host.has_password = false;
                        host.thumbnail_at = None;
                        removed.push(host);
                    }
                    (removed, retained, errors)
                })
                .await;
            let _ = entity.update(cx, |this, cx| {
                this.hosts
                    .retain(|host| !removed.iter().any(|removed| removed.id == host.id));
                for host in retained {
                    this.refresh_host(host);
                }
                if !removed.is_empty() {
                    let count = removed.len();
                    let message = if count == 1 {
                        format!("Deleted {}", removed[0].friendly_name)
                    } else {
                        format!("Deleted {count} hosts. Saved passwords are gone.")
                    };
                    this.show_undo_notice(message, removed, cx);
                }
                if !errors.is_empty() {
                    this.show_notice(NoticeKind::Error, errors.join("\n"), false, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn restore_deleted_hosts(
        &mut self,
        hosts: Vec<HostProfile>,
        cx: &mut Context<Self>,
    ) {
        for host in hosts {
            match self.store.save_host(&host) {
                Ok(()) => self.refresh_host(host),
                Err(error) => self.show_notice(
                    NoticeKind::Error,
                    format!("Could not restore {}: {error}", host.friendly_name),
                    false,
                    cx,
                ),
            }
        }
        cx.notify();
    }
}
