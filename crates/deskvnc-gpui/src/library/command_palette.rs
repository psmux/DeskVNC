use gpui::{
    div, prelude::*, px, rgb, rgba, AnyElement, Context, MouseButton, ScrollHandle, Window,
};

use crate::icons::icon;

use super::{app_menu::Command, catalog::fuzzy_score, tabs::Id, Field, Library};

#[derive(Default)]
pub(super) struct CommandPalette {
    pub query: String,
    pub selected: usize,
    scroll: ScrollHandle,
}

#[derive(Clone)]
enum Action {
    Host(String),
    Tab(Id),
    App(Command),
    Scan,
    SwitchLayout,
    Preferences,
    RefreshLibrary,
}

struct Entry {
    title: String,
    detail: String,
    action: Action,
    score: i32,
}

impl Library {
    pub(super) fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_viewer_input(cx);
        self.catalog.menu = None;
        self.command_palette = Some(CommandPalette::default());
        self.select(Field::CommandQuery, window, cx);
    }

    fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.command_palette = None;
        self.reset_tab_focus(window, cx);
        cx.notify();
    }

    fn palette_entries(&self, query: &str) -> Vec<Entry> {
        let mut results = Vec::new();
        for host in &self.hosts {
            let endpoint = format!("{}:{}", host.address, host.port);
            let haystack = format!("{} {}", host.friendly_name, host.address);
            if let Some(score) = fuzzy_score(query, &haystack) {
                results.push(Entry {
                    title: host.friendly_name.clone(),
                    detail: endpoint,
                    action: Action::Host(host.id.clone()),
                    score: score + 10,
                });
            }
        }
        let mut push = |title: String, detail: String, action| {
            if let Some(score) = fuzzy_score(query, &title) {
                results.push(Entry {
                    title,
                    detail,
                    action,
                    score,
                });
            }
        };
        let primary = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        for (index, (id, name)) in self.tab_titles().enumerate() {
            push(
                format!("Go to {name}"),
                if index < 8 {
                    format!("{primary}+{}", index + 2)
                } else {
                    String::new()
                },
                Action::Tab(id),
            );
        }
        for (title, detail, command) in [
            ("New host…", "", Command::NewHost),
            ("Import Remote Desktop file…", "", Command::ImportRdp),
            ("Connect to an address…", "T", Command::QuickConnect),
            ("About DeskVNCViewer", "", Command::About),
            ("Help & keyboard shortcuts", "", Command::About),
        ] {
            push(
                title.into(),
                if detail.is_empty() {
                    String::new()
                } else {
                    format!("{primary}+{detail}")
                },
                Action::App(command),
            );
        }
        push(
            if self.scan_progress_active() {
                "Stop scan"
            } else {
                "Scan network"
            }
            .into(),
            String::new(),
            Action::Scan,
        );
        push(
            if self.catalog.list {
                "Switch to grid view"
            } else {
                "Switch to list view"
            }
            .into(),
            String::new(),
            Action::SwitchLayout,
        );
        push(
            "Open Preferences".into(),
            String::new(),
            Action::Preferences,
        );
        push(
            "Refresh library".into(),
            String::new(),
            Action::RefreshLibrary,
        );
        results.sort_by_key(|entry| -entry.score);
        results.truncate(12);
        results
    }

    pub(super) fn command_palette_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(palette) = &self.command_palette else {
            return false;
        };
        match key {
            "escape" => self.close_command_palette(window, cx),
            "up" | "down" => {
                let size = self.palette_entries(&palette.query).len();
                let Some(palette) = &mut self.command_palette else {
                    return false;
                };
                palette.selected = if key == "up" {
                    palette.selected.saturating_sub(1)
                } else {
                    palette
                        .selected
                        .saturating_add(1)
                        .min(size.saturating_sub(1))
                };
                let scroll = palette.scroll.clone();
                let selected = palette.selected;
                window.on_next_frame(move |_, _| scroll.scroll_to_item(selected));
                cx.notify();
            }
            "enter" | "return" => {
                if let Some(entry) = self
                    .palette_entries(&palette.query)
                    .into_iter()
                    .nth(palette.selected)
                {
                    self.run_palette_action(entry.action, window, cx);
                }
            }
            _ => return false,
        }
        true
    }

    fn run_palette_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.close_command_palette(window, cx);
        match action {
            Action::Host(id) => {
                if let Some(host) = self.hosts.iter().find(|host| host.id == id).cloned() {
                    let result = self.start_host(&host, window, cx);
                    self.set_result(result, cx);
                }
            }
            Action::Tab(id) => self.select_tab(Some(id), window, cx),
            Action::App(command) => self.run_menu(command, window, cx),
            Action::Scan if self.scan_progress_active() => self.stop_scan(cx),
            Action::Scan => self.start_discovery_scan(cx),
            Action::SwitchLayout => self.set_list_view(!self.catalog.list, cx),
            Action::Preferences => self.open_preferences(cx),
            Action::RefreshLibrary => {
                let result = self.store.list_hosts().map(|hosts| self.hosts = hosts);
                self.set_result(result.map_err(Into::into), cx);
            }
        }
    }

    pub(super) fn command_palette_view(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.command_palette.as_ref()?;
        let palette = self.palette;
        let results = self.palette_entries(&state.query);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .bg(rgba(0x00000088))
                .occlude()
                .pt(window.viewport_size().height * 0.18)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_command_palette(window, cx)),
                )
                .child(
                    div()
                        .w(px(560.))
                        .max_w_full()
                        .bg(rgb(palette.surface))
                        .border_1()
                        .border_color(rgb(palette.outline))
                        .rounded_lg()
                        .shadow_lg()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .border_b_1()
                                .border_color(rgb(palette.outline))
                                .child(self.field(
                                    "command-query",
                                    Field::CommandQuery,
                                    &state.query,
                                    "Connect to a host or run a command…",
                                    cx,
                                )),
                        )
                        .child(
                            div()
                                .id("command-results")
                                .max_h(px(320.))
                                .overflow_y_scroll()
                                .track_scroll(&state.scroll)
                                .p_2()
                                .when(results.is_empty(), |list| {
                                    list.child(
                                        div()
                                            .py_5()
                                            .text_center()
                                            .text_color(rgb(palette.secondary))
                                            .child(format!("No matches for “{}”", state.query)),
                                    )
                                })
                                .children(results.into_iter().enumerate().map(|(index, entry)| {
                                    let action = entry.action;
                                    let artwork = if matches!(action, Action::Host(_)) {
                                        "monitor"
                                    } else {
                                        "bolt"
                                    };
                                    div()
                                        .id(("command-choice", index))
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .px_2()
                                        .py_2()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .when(state.selected == index, |row| {
                                            row.bg(rgb(palette.selected))
                                        })
                                        .hover(|row| row.bg(rgb(palette.selected)))
                                        .child(icon(artwork, 14., palette.secondary))
                                        .child(
                                            div().flex_1().min_w_0().truncate().child(entry.title),
                                        )
                                        .child(
                                            div()
                                                .text_color(rgb(palette.secondary))
                                                .child(entry.detail),
                                        )
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.run_palette_action(action.clone(), window, cx)
                                        }))
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}
