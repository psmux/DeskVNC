use super::onboarding::Palette;
use gpui::{
    deferred, div, img, prelude::*, px, rgb, AnyElement, Context, Div, FontWeight, ObjectFit,
    SharedString, Stateful, Window,
};
use remote_core::ProtocolKind;
use vnc_store::HostProfile;

use crate::icons::icon;

use super::{
    catalog::{matches_query, HostFilter, Menu, Sort},
    controls::{icon_segment, segment_group},
    session_windows::WindowMode,
    view::{button, button_shell, error_line},
    Field, Library,
};

const SIDEBAR: f32 = 210.;
const GAP: f32 = 15.;

impl Library {
    pub(super) fn host_library(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let hosts = self.catalog.hosts(&self.hosts, &self.search);
        let query = self.search.trim().to_lowercase();
        let nearby: Vec<_> = self
            .unsaved_nearby()
            .filter(|host| matches_query(host, &query))
            .collect();
        let width: f32 = window.viewport_size().width.into();
        let sidebar = if width >= 980. { SIDEBAR } else { 162. };
        let available = (width - sidebar - 32.).max(250.);
        let compact = self.preference("compact", false);
        let gap = if compact { 9. } else { GAP };
        let columns = ((available + gap) / if compact { 190. } else { 244. })
            .floor()
            .clamp(1., if compact { 6. } else { 4. });
        let card_width = ((available - (columns - 1.) * gap) / columns).floor();
        let in_nearby = self.catalog.filter == HostFilter::Nearby;

        let mut contents = div().flex().flex_col().gap_5();
        if !hosts.is_empty() {
            contents = contents.child(if self.catalog.list {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(hosts.iter().map(|host| self.host_row(host, cx)))
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(gap))
                    .children(
                        hosts
                            .iter()
                            .map(|host| self.host_card(host, card_width, cx)),
                    )
                    .into_any_element()
            });
        }
        let show_nearby = matches!(self.catalog.filter, HostFilter::All | HostFilter::Nearby);
        if show_nearby && !nearby.is_empty() {
            contents = contents.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.secondary))
                            .child(if in_nearby {
                                "Nearby"
                            } else {
                                "Nearby, not yet saved"
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(gap))
                            .children(nearby.iter().map(|host| {
                                self.nearby_card(host, (card_width * 1.25).min(available), cx)
                            })),
                    ),
            );
        } else if hosts.is_empty() {
            contents = contents.child(self.empty_library(cx));
        }

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.toolbar(width, cx))
            .child(self.quick_connect_bar(width, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(sidebar, cx))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .id("hosts-scroll")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .p(px(16.))
                                    .child(contents),
                            )
                            .children(self.selection_bar(cx)),
                    ),
            )
            .when(self.editor.is_none(), |root| {
                root.children(self.error.as_deref().map(error_line))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h(px(29.))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(rgb(palette.outline))
                    .bg(rgb(palette.canvas))
                    .text_size(px(10.))
                    .text_color(rgb(palette.secondary))
                    .child(div().size(px(5.)).rounded_sm().bg(rgb(palette.secondary)))
                    .child("No agent connected"),
            )
            .into_any_element()
    }

    fn toolbar(&self, width: f32, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .items_center()
            .gap(px(11.))
            .px_4()
            .h(px(50.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(palette.outline))
            .bg(rgb(palette.surface))
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("DeskVNCViewer"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(95.))
                    .max_w(px(420.))
                    .child(self.field(
                        "search",
                        Field::Search,
                        &self.search,
                        if width < 1050. {
                            "Search"
                        } else if cfg!(target_os = "macos") {
                            "Search or press Cmd+K"
                        } else {
                            "Search or press Ctrl+K"
                        },
                        cx,
                    )),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .when(width >= 1050., |bar| {
                        bar.child(div().text_color(rgb(palette.secondary)).child("Sort"))
                    })
                    .child(
                        button(palette, "sort", self.catalog.sort.label(), false)
                            .w(px(115.))
                            .justify_between()
                            .child(icon("chevron", 13., palette.secondary))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Sort, cx)),
                            ),
                    )
                    .children((self.catalog.menu == Some(Menu::Sort)).then(|| {
                        deferred(menu_panel(palette).top(px(34.)).right_0().children(
                            [Sort::Name, Sort::Recent, Sort::Frequency, Sort::Group].map(|sort| {
                                menu_item(palette, sort.label(), sort.label()).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_sort(sort, cx);
                                    }),
                                )
                            }),
                        ))
                        .with_priority(2)
                    })),
            )
            .child(self.layout_switch(cx))
            .child(self.window_mode_switch(cx))
            .child(
                icon_button(
                    palette,
                    "live-previews",
                    "activity",
                    self.catalog.live_previews,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_live_previews(!this.catalog.live_previews, cx)
                })),
            )
            .child(self.scan_button(width, cx))
            .when(width >= 960., |bar| {
                bar.child(
                    button(palette, "import-rdp", "Import .rdp", false)
                        .on_click(cx.listener(|this, _, window, cx| this.import_rdp(window, cx))),
                )
            })
            .child(
                button_shell(palette, "new-host", true)
                    .child(icon("plus", 14., palette.inset))
                    .child("New Host")
                    .on_click(cx.listener(|this, _, window, cx| this.edit_host(None, window, cx))),
            )
            .when(width >= 900., |bar| {
                bar.child(
                    icon_button(palette, "help", "help", false)
                        .on_click(cx.listener(|this, _, _, cx| this.show_about(cx))),
                )
            })
    }

    fn layout_switch(&self, cx: &Context<Self>) -> Div {
        segment_group(self.palette).children([(false, "grid"), (true, "list")].map(
            |(list, name)| {
                icon_segment(self.palette, name, self.catalog.list == list, !list)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_list_view(list, cx)))
            },
        ))
    }

    fn window_mode_switch(&self, cx: &Context<Self>) -> Div {
        segment_group(self.palette).children(
            [(WindowMode::Windows, "windows"), (WindowMode::Tabs, "tabs")].map(|(mode, id)| {
                icon_segment(
                    self.palette,
                    id,
                    self.window_mode == mode,
                    mode == WindowMode::Windows,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.set_window_mode(mode, cx)))
            }),
        )
    }
    fn sidebar(&self, width: f32, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let groups = self.group_rows(None, 0, cx);
        div()
            .id("sidebar")
            .w(px(width))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .p(px(10.))
            .bg(rgb(palette.surface))
            .border_r_1()
            .border_color(rgb(palette.outline))
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_1()
                    .child(self.nav_item(
                        HostFilter::Nearby,
                        "Nearby",
                        "bolt",
                        Some(self.unsaved_nearby().count()),
                        cx,
                    ))
                    .child(self.nav_item(
                        HostFilter::All,
                        "All Hosts",
                        "monitor",
                        Some(self.hosts.len()),
                        cx,
                    ))
                    .child(self.nav_item(
                        HostFilter::Favorites,
                        "Favorites",
                        "star",
                        Some(self.catalog.favorites.len()),
                        cx,
                    ))
                    .child(self.nav_item(HostFilter::Recents, "Recents", "clock", None, cx))
                    .child(self.organizer_heading(super::organizer::CategoryKind::Group, cx))
                    .children(
                        self.organizer
                            .groups_visible
                            .then_some(groups)
                            .into_iter()
                            .flatten(),
                    )
                    .when(
                        self.organizer.groups_visible && self.catalog.groups.is_empty(),
                        |d| d.child(empty_section(palette, "No groups yet")),
                    )
                    .child(self.organizer_heading(super::organizer::CategoryKind::Tag, cx))
                    .children(self.organizer.tags_visible.then(|| self.tag_rows(cx)))
                    .when(
                        self.organizer.tags_visible && self.catalog.tags.is_empty(),
                        |d| d.child(empty_section(palette, "No tags yet")),
                    ),
            )
            .child(self.sidebar_footer(cx))
            .into_any_element()
    }

    pub(super) fn nav_item(
        &self,
        filter: HostFilter,
        label: &str,
        artwork: &'static str,
        count: Option<usize>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let palette = self.palette;
        let active = self.catalog.filter == filter;
        div()
            .id(SharedString::from(format!("nav-{label}")))
            .flex()
            .items_center()
            .gap(px(10.))
            .px_2()
            .h(px(28.))
            .rounded_md()
            .cursor_pointer()
            .bg(if active {
                rgb(palette.selected)
            } else {
                rgb(palette.surface)
            })
            .hover(|d| {
                d.bg(rgb(if active {
                    palette.selected
                } else {
                    palette.inset
                }))
            })
            .text_color(rgb(if active {
                palette.primary
            } else {
                palette.secondary
            }))
            .child(icon(
                artwork,
                14.,
                if active {
                    palette.accent
                } else {
                    palette.secondary
                },
            ))
            .child(div().flex_1().truncate().child(label.to_owned()))
            .children(count.filter(|count| *count > 0).map(|count| {
                div()
                    .text_color(rgb(palette.secondary))
                    .child(count.to_string())
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.set_filter(filter.clone(), cx)))
    }

    fn host_card(&self, host: &HostProfile, width: f32, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let image = self.thumbnail(host, width * 0.625, cx);
        self.host_container(host, cx)
            .w(px(width))
            .flex_col()
            .child(
                div().relative().child(image).child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_2()
                        .flex()
                        .justify_center()
                        .items_center()
                        .gap_2()
                        .opacity(if self.host_selection.selected.contains(&host.id) {
                            1.
                        } else {
                            0.
                        })
                        .group_hover("host", |row| row.opacity(1.))
                        .children(self.host_connect(host, cx))
                        .child(self.host_actions(host, cx)),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(11.))
                    .py(px(8.))
                    .min_h(px(51.))
                    .child(host_description(
                        palette,
                        host,
                        self.host_has_live_session(host, cx),
                    )),
            )
            .into_any_element()
    }

    fn host_row(&self, host: &HostProfile, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        self.host_container(host, cx)
            .items_center()
            .gap(px(12.))
            .p_2()
            .child(
                self.thumbnail(host, 39., cx)
                    .w(px(68.))
                    .rounded_md()
                    .overflow_hidden(),
            )
            .child(host_description(
                palette,
                host,
                self.host_has_live_session(host, cx),
            ))
            .children(self.host_connect(host, cx))
            .child(self.host_actions(host, cx))
            .into_any_element()
    }

    fn host_container(&self, host: &HostProfile, cx: &Context<Self>) -> Stateful<Div> {
        let palette = self.palette;
        let selected = self.host_selection.selected.contains(&host.id);
        let row = host.clone();
        let id = host.id.clone();
        div()
            .id(SharedString::from(host.id.clone()))
            .group("host")
            .flex()
            .flex_shrink_0()
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(if selected {
                palette.accent
            } else {
                palette.outline
            }))
            .bg(rgb(palette.surface))
            .overflow_hidden()
            .hover(|style| {
                style.border_color(rgb(if selected {
                    palette.accent
                } else {
                    palette.secondary
                }))
            })
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        let result = this.start_host(&row, window, cx);
                        this.set_result(result, cx);
                    } else {
                        this.select_host(&row.id, event.modifiers(), cx);
                    }
                }),
            )
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.open_host_context(id.clone(), event.position, cx);
                }),
            )
    }

    fn host_connect(&self, host: &HostProfile, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let palette = self.palette;
        host.protocol_kind()
            .is_some_and(|kind| self.drivers.get(kind).is_some())
            .then(|| {
                let profile = host.clone();
                button(palette, "connect-host", "Connect", false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        let result = this.start_host(&profile, window, cx);
                        this.set_result(result, cx);
                    },
                ))
            })
    }

    fn host_actions(&self, host: &HostProfile, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let id = host.id.clone();
        let profile = host.clone();
        let favorite = self.catalog.favorites.contains(&host.id);
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .child(
                icon_button(palette, "edit-host", "edit", false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edit_host(Some(profile.clone()), window, cx);
                    },
                )),
            )
            .child(
                icon_button(palette, "favorite", "star", favorite).on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_favorite(&id, cx);
                    },
                )),
            )
    }

    fn thumbnail(&self, host: &HostProfile, height: f32, cx: &Context<Self>) -> Stateful<Div> {
        let palette = self.palette;
        let path = self.store.thumbnail_path(&host.id);
        let frame = self
            .catalog
            .live_previews
            .then(|| self.live_frame(host, cx))
            .flatten();
        div()
            .id("thumbnail")
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h(px(height))
            .cursor_pointer()
            .bg(rgb(tile_color(self.palette, host)))
            .rounded_t(px(8.))
            .overflow_hidden()
            .child(if let Some(frame) = frame {
                img(frame)
                    .w_full()
                    .h_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            } else if path.is_file() {
                img(path)
                    .w_full()
                    .h_full()
                    .object_fit(ObjectFit::Cover)
                    .rounded_t(px(8.))
                    .into_any_element()
            } else {
                icon(
                    "monitor",
                    if height < 50. { 18. } else { 36. },
                    palette.secondary,
                )
                .into_any_element()
            })
    }

    fn nearby_card(&self, host: &HostProfile, width: f32, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let add = host.clone();
        let connect = host.clone();
        let double_click = host.clone();
        let security = self
            .discovery
            .as_ref()
            .and_then(|discovery| discovery.security.get(&host.id))
            .cloned();
        div()
            .id(SharedString::from(host.id.clone()))
            .w(px(width))
            .flex_shrink_0()
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(palette.outline))
            .overflow_hidden()
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        let result = this.start_host(&double_click, window, cx);
                        this.set_result(result, cx);
                    }
                }),
            )
            .child(self.thumbnail(host, width * 0.625, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p(px(11.))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_end()
                            .child(host_description(palette, host, true))
                            .children(security.map(|security| {
                                div()
                                    .flex()
                                    .gap_1()
                                    .items_center()
                                    .text_color(rgb(palette.secondary))
                                    .child(icon("lock", 12., palette.secondary))
                                    .child(security)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                button_shell(palette, "add-nearby", false)
                                    .flex_1()
                                    .child(icon("plus", 12., palette.secondary))
                                    .child("Add host")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.add_nearby(&add, window, cx)
                                    })),
                            )
                            .child(
                                button_shell(palette, "connect-nearby", false)
                                    .child(icon("bolt", 13., palette.secondary))
                                    .child("Connect")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        let result = this.start_host(&connect, window, cx);
                                        this.set_result(result, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn empty_library(&self, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let search = self.search.trim();
        let nearby = self.catalog.filter == HostFilter::Nearby;
        let scan = nearby || (self.hosts.is_empty() && search.is_empty());
        let (heading, detail) = if nearby {
            ("Nothing discovered yet".to_owned(), "Some computers don't advertise themselves on the network. You can actively scan this subnet, or add a computer by address.")
        } else if !search.is_empty() {
            (format!("No computers match “{search}”"), "")
        } else if self.hosts.is_empty() {
            ("Let's find your computers".to_owned(), "DeskVNCViewer can discover computers on your local network automatically, or you can add one by address.")
        } else {
            (
                match self.catalog.filter {
                    HostFilter::Favorites => "No favorites",
                    HostFilter::Recents => "No recent sessions",
                    _ => "No hosts in this view",
                }
                .to_owned(),
                "",
            )
        };
        let query = search.to_owned();
        div()
            .w_full()
            .py(px(74.))
            .px_3()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(icon(
                if nearby { "bolt" } else { "monitor" },
                48.,
                palette.tertiary,
            ))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(heading),
            )
            .when(!detail.is_empty(), |body| {
                body.child(
                    div()
                        .max_w(px(455.))
                        .text_center()
                        .text_color(rgb(palette.secondary))
                        .child(detail),
                )
            })
            .when(scan || !search.is_empty(), |body| {
                body.child(
                    div()
                        .flex()
                        .gap_2()
                        .when(scan, |row| {
                            row.child(
                                button(
                                    palette,
                                    "empty-scan",
                                    if nearby {
                                        "Scan this network"
                                    } else {
                                        "Find computers on my network"
                                    },
                                    true,
                                )
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.start_discovery_scan(cx)),
                                ),
                            )
                        })
                        .child(
                            button(
                                palette,
                                "empty-new",
                                if search.is_empty() {
                                    "Add a computer manually".to_owned()
                                } else {
                                    format!("Add “{search}” as a new host")
                                },
                                !scan,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    if query.is_empty() {
                                        this.edit_host(None, window, cx);
                                    } else {
                                        this.open_editor(
                                            HostProfile {
                                                address: query.clone(),
                                                friendly_name: query.clone(),
                                                ..HostProfile::default()
                                            },
                                            false,
                                            window,
                                            cx,
                                        );
                                    }
                                },
                            )),
                        ),
                )
            })
            .into_any_element()
    }

    pub(super) fn toggle_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.release_viewer_input(cx);
        self.catalog.menu = (self.catalog.menu != Some(menu)).then_some(menu);
        cx.notify();
    }
}

fn host_description(palette: Palette, host: &HostProfile, online: bool) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .min_w_0()
        .flex_1()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(
                    div()
                        .size(px(7.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(rgb(if online { 0x5bbb87 } else { palette.tertiary })),
                )
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(host.friendly_name.clone()),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .min_w_0()
                .text_color(rgb(palette.secondary))
                .child(chip(palette, os_label(host.os_hint.as_deref())))
                .child(chip(palette, protocol_label(&host.protocol)))
                .child(div().min_w_0().truncate().child(host.address.clone())),
        )
}

fn chip(palette: Palette, label: &'static str) -> Div {
    div()
        .flex_shrink_0()
        .rounded_sm()
        .px(px(5.))
        .bg(rgb(palette.inset))
        .text_size(px(10.))
        .child(label)
}

pub(super) fn protocol_label(protocol: &str) -> &'static str {
    match ProtocolKind::parse(protocol) {
        Some(ProtocolKind::Vnc) => "VNC",
        Some(ProtocolKind::Rdp) => "RDP",
        Some(ProtocolKind::Ssh) => "SSH",
        Some(ProtocolKind::Boundary) => "Boundary",
        _ if protocol.eq_ignore_ascii_case("gamestream") => "GameStream",
        _ => "Remote",
    }
}

pub(super) fn os_label(os: Option<&str>) -> &'static str {
    match os {
        Some("windows") => "Windows",
        Some("macos") => "macOS",
        Some("linux") => "Linux",
        _ => "Remote",
    }
}

fn tile_color(palette: Palette, host: &HostProfile) -> u32 {
    if host.protocol == "gamestream" {
        return 0x7263a6;
    }
    match host.id.as_str() {
        "demo-nearby-one" => 0x2d2334,
        "demo-nearby-two" => 0x192c25,
        _ if host.protocol == "rdp" => palette.inset,
        _ => palette.canvas,
    }
}

fn empty_section(palette: Palette, text: &'static str) -> Div {
    div()
        .text_color(rgb(palette.secondary))
        .px_2()
        .pb_1()
        .child(text)
}

pub(super) fn icon_button(
    palette: Palette,
    id: &'static str,
    artwork: &'static str,
    active: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded_md()
        .border_1()
        .border_color(rgb(palette.outline))
        .bg(rgb(if active {
            palette.selected
        } else {
            palette.surface
        }))
        .hover(|d| d.bg(rgb(palette.selected)))
        .cursor_pointer()
        .child(icon(
            artwork,
            14.,
            if active {
                palette.accent
            } else {
                palette.secondary
            },
        ))
}

pub(super) fn menu_panel(palette: Palette) -> Div {
    div()
        .absolute()
        .min_w(px(150.))
        .p_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(palette.outline))
        .bg(rgb(palette.surface))
        .shadow_lg()
        .occlude()
}

pub(super) fn menu_item(
    palette: Palette,
    id: &'static str,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    div()
        .id(id)
        .py(px(5.))
        .px_2()
        .rounded_sm()
        .cursor_pointer()
        .whitespace_nowrap()
        .hover(|d| d.bg(rgb(palette.selected)))
        .child(label.into())
}
