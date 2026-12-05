use gpui::{
    deferred, div, prelude::*, px, relative, rgb, AnyElement, Context, PromptLevel, ScrollHandle,
    Window,
};
use vnc_discovery::{
    networks::{self, RangeVerdict, ScanNetwork},
    Subnet,
};

use crate::icons::icon;

use super::{
    catalog::{HostFilter, Menu},
    catalog_view::{menu_item, menu_panel},
    overlays::dialog,
    view::{button, button_shell, error_line},
    Field, Library,
};

const LAST_SCAN: &str = "gpui-last-scan-range";

#[derive(Default)]
pub(super) struct ScanPicker {
    inventory: Option<Vec<ScanNetwork>>,
    pub range: Option<String>,
    error: Option<String>,
    last: Option<String>,
    selected: Option<usize>,
    scroll: ScrollHandle,
}

impl ScanPicker {
    fn network_count(&self) -> usize {
        self.inventory.as_ref().map_or(0, Vec::len)
    }

    fn repeat_index(&self) -> Option<usize> {
        self.last
            .as_ref()
            .filter(|last| {
                !self
                    .inventory
                    .iter()
                    .flatten()
                    .any(|network| network.cidrs.join("\n") == **last)
            })
            .map(|_| self.network_count())
    }

    fn custom_index(&self) -> usize {
        self.network_count() + usize::from(self.repeat_index().is_some())
    }

    fn can_select(&self, index: usize) -> bool {
        self.inventory
            .as_ref()
            .and_then(|list| list.get(index))
            .map_or_else(
                || index <= self.custom_index(),
                |net| matches!(net.verdict, RangeVerdict::Scan | RangeVerdict::Confirm),
            )
    }
}

impl Library {
    pub(super) fn scan_button(&self, toolbar_width: f32, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let scan = self
            .discovery
            .as_ref()
            .and_then(|discovery| discovery.scan.as_ref());
        let progress = scan
            .and_then(|scan| scan.progress)
            .filter(|(_, total)| *total > 0);
        let stopping = scan.is_some_and(|scan| scan.stopping());
        let show_count = toolbar_width >= 1100.;
        let button_width = if show_count { 184. } else { 124. };
        let label = match scan {
            None => "Scan network".to_owned(),
            Some(_) if stopping => "Stopping…".to_owned(),
            Some(_) => progress.filter(|_| show_count).map_or_else(
                || "Stop scan".to_owned(),
                |(done, total)| format!("Stop scan {done} of {total}"),
            ),
        };
        div()
            .relative()
            .flex()
            .flex_shrink_0()
            .child(
                button_shell(palette, "scan-network", false)
                    .relative()
                    .w(px(button_width))
                    .overflow_hidden()
                    .rounded_r_none()
                    .when(self.field == Some(Field::ScanButton), |button| {
                        button.border_color(rgb(palette.accent))
                    })
                    .child(icon(
                        if scan.is_some() { "stop" } else { "bolt" },
                        14.,
                        palette.secondary,
                    ))
                    .child(div().truncate().child(label))
                    .children(progress.map(|(done, total)| {
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(2.))
                            .bg(rgb(palette.selected))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(done.min(total) as f32 / total as f32))
                                    .bg(rgb(palette.accent)),
                            )
                    }))
                    .when(stopping, |button| button.opacity(0.65).cursor_default())
                    .when(!stopping, |button| {
                        button.on_click(cx.listener(|this, _, window, cx| {
                            this.select(Field::ScanButton, window, cx);
                            this.activate_scan(cx);
                        }))
                    }),
            )
            .child(
                button_shell(palette, "scan-networks", false)
                    .rounded_l_none()
                    .border_l_0()
                    .w(px(27.))
                    .px_0()
                    .child(icon("chevron", 14., palette.secondary))
                    .when(scan.is_none() && !self.demo, |button| {
                        button.on_click(cx.listener(|this, _, window, cx| {
                            this.select(Field::ScanButton, window, cx);
                            this.toggle_scan_picker(cx);
                        }))
                    })
                    .when(scan.is_some() || self.demo, |button| {
                        button.opacity(0.55).cursor_default()
                    }),
            )
            .children((self.catalog.menu == Some(Menu::Scan)).then(|| {
                let mut menu = menu_panel(palette)
                    .top(px(33.))
                    .right_0()
                    .w(px(340.))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        if this.catalog.menu == Some(Menu::Scan) {
                            this.catalog.menu = None;
                            cx.notify();
                        }
                    }));
                if let Some(networks) = &self.scan_picker.inventory {
                    menu = menu.child(
                        div()
                            .id("scan-network-list")
                            .max_h(px(305.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scan_picker.scroll)
                            .children(networks.iter().enumerate().map(|(index, network)| {
                                let range = network.cidrs.join("\n");
                                let can_scan = matches!(
                                    network.verdict,
                                    RangeVerdict::Scan | RangeVerdict::Confirm
                                );
                                let detail = match network.verdict {
                                    RangeVerdict::TooLarge => "Range is too large".to_owned(),
                                    RangeVerdict::Public => "Outside a private network".to_owned(),
                                    _ => format!("{} addresses", network.addresses),
                                };
                                div()
                                    .id(gpui::SharedString::from(network.id.clone()))
                                    .px_2()
                                    .py_1()
                                    .rounded_sm()
                                    .when(self.scan_picker.selected == Some(index), |row| {
                                        row.bg(rgb(palette.selected))
                                    })
                                    .child(div().child(network.name.clone()))
                                    .child(div().text_color(rgb(palette.secondary)).child(format!(
                                        "{} · {detail}{}",
                                        network.range,
                                        if self.scan_picker.last.as_ref() == Some(&range) {
                                            " · Last scanned"
                                        } else {
                                            ""
                                        }
                                    )))
                                    .when(can_scan, |row| {
                                        row.cursor_pointer()
                                            .hover(|row| row.bg(rgb(palette.selected)))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.choose_scan_range(&range, window, cx)
                                            }))
                                    })
                                    .when(!can_scan, |row| row.opacity(0.6))
                            })),
                    );
                } else {
                    menu = menu.child(div().px_2().py_1().child("Finding networks…"));
                }
                if let Some(index) = self.scan_picker.repeat_index() {
                    let range = self.scan_picker.last.clone().unwrap_or_default();
                    let description = range.lines().collect::<Vec<_>>().join(", ");
                    menu = menu.child(
                        menu_item(palette, "last-scan", format!("Scan {description} again"))
                            .when(self.scan_picker.selected == Some(index), |row| {
                                row.bg(rgb(palette.selected))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_scan_range(&range, window, cx);
                            })),
                    );
                }
                deferred(
                    menu.child(
                        menu_item(palette, "scan-range", "Scan an address range…")
                            .when(
                                self.scan_picker.selected == Some(self.scan_picker.custom_index()),
                                |row| row.bg(rgb(palette.selected)),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_scan_range(window, cx);
                            })),
                    ),
                )
                .with_priority(2)
            }))
            .into_any_element()
    }

    fn activate_scan(&mut self, cx: &mut Context<Self>) {
        if self.demo {
            self.refresh_demo_nearby();
            self.set_filter(HostFilter::Nearby, cx);
        } else if self.scan_progress_active() {
            self.stop_scan(cx);
        } else {
            self.catalog.menu = None;
            self.start_discovery_scan(cx);
        }
    }

    fn open_scan_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.catalog.menu = None;
        self.scan_picker.range = Some(self.scan_picker.last.clone().unwrap_or_default());
        self.scan_picker.error = None;
        self.select(Field::ScanRange, window, cx);
    }

    pub(super) fn scan_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.catalog.menu != Some(Menu::Scan) {
            if self.field != Some(Field::ScanButton) {
                return false;
            }
            match key {
                "enter" | "return" | "space" | " " => self.activate_scan(cx),
                "up" | "down" if !self.demo && !self.scan_progress_active() => {
                    self.toggle_scan_picker(cx);
                }
                _ => return false,
            }
            return true;
        }
        let last = self.scan_picker.custom_index();
        match key {
            "up" | "down" | "home" | "end" => {
                let current = self.scan_picker.selected;
                let candidates = 0..=last;
                let next = match key {
                    "home" => candidates
                        .clone()
                        .find(|&index| self.scan_picker.can_select(index)),
                    "end" => Some(last),
                    "up" => candidates
                        .clone()
                        .rev()
                        .find(|&index| {
                            current.is_none_or(|current| index < current)
                                && self.scan_picker.can_select(index)
                        })
                        .or(Some(last)),
                    _ => candidates
                        .clone()
                        .find(|&index| {
                            current.is_none_or(|current| index > current)
                                && self.scan_picker.can_select(index)
                        })
                        .or_else(|| {
                            candidates
                                .clone()
                                .find(|&index| self.scan_picker.can_select(index))
                        }),
                };
                self.scan_picker.selected = next;
                if let Some(index) = next.filter(|&index| index < self.scan_picker.network_count())
                {
                    self.scan_picker.scroll.scroll_to_item(index);
                }
            }
            "enter" | "return" | "space" | " " => {
                if let Some(index) = self.scan_picker.selected {
                    if index == last {
                        self.open_scan_range(window, cx);
                    } else {
                        let range = self
                            .scan_picker
                            .inventory
                            .as_ref()
                            .and_then(|list| list.get(index))
                            .map(|network| network.cidrs.join("\n"))
                            .or_else(|| self.scan_picker.last.clone());
                        if let Some(range) = range {
                            self.choose_scan_range(&range, window, cx);
                        }
                    }
                }
            }
            "escape" | "tab" => self.catalog.menu = None,
            _ => return false,
        }
        cx.notify();
        key != "tab"
    }

    pub(super) fn scan_progress_active(&self) -> bool {
        self.discovery
            .as_ref()
            .is_some_and(|discovery| discovery.scan.is_some())
    }

    fn toggle_scan_picker(&mut self, cx: &mut Context<Self>) {
        self.toggle_menu(Menu::Scan, cx);
        if self.catalog.menu != Some(Menu::Scan) {
            return;
        }
        self.scan_picker.last = self.store.get_setting(LAST_SCAN).ok().flatten();
        self.scan_picker.inventory = None;
        self.scan_picker.selected = None;
        cx.spawn(async move |entity, async_cx| {
            let list = async_cx
                .background_executor()
                .spawn(async { networks::list_networks() })
                .await;
            let _ = entity.update(async_cx, |this, cx| {
                this.scan_picker.inventory = Some(list);
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_scan_range(&mut self, ranges: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.scan_progress_active() {
            return;
        }
        let requested: Result<Vec<_>, _> = ranges.lines().map(networks::parse_cidr).collect();
        let outcome = requested.and_then(|subnets| {
            if subnets.is_empty() {
                return Err("Enter an IPv4 address or range.".to_owned());
            }
            let (verdict, addresses) = networks::judge_ranges(&subnets);
            match verdict {
                RangeVerdict::Scan | RangeVerdict::Confirm => Ok((subnets, verdict, addresses)),
                RangeVerdict::TooLarge => Err("Choose a range no larger than /16.".to_owned()),
                RangeVerdict::Public => {
                    Err("Choose an address range inside a private network.".to_owned())
                }
            }
        });
        let (subnets, verdict, addresses) = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                if self.scan_picker.range.is_some() {
                    self.scan_picker.error = Some(error);
                } else {
                    self.error = Some(error);
                }
                cx.notify();
                return;
            }
        };
        self.catalog.menu = None;
        self.close_scan_range(cx);
        if verdict == RangeVerdict::Confirm {
            let choice = window.prompt(
                PromptLevel::Warning,
                "Scan a large address range?",
                Some(&format!("This range has {addresses} addresses.")),
                &["Cancel", "Scan"],
                cx,
            );
            cx.spawn(async move |entity, cx| {
                if choice.await == Ok(1) {
                    let _ = entity.update(cx, |view, cx| view.run_scan_range(subnets, true, cx));
                }
            })
            .detach();
        } else {
            self.run_scan_range(subnets, false, cx);
        }
    }

    fn run_scan_range(&mut self, ranges: Vec<Subnet>, confirmed: bool, cx: &mut Context<Self>) {
        if self.scan_progress_active() {
            return;
        }
        let setting = ranges
            .iter()
            .map(networks::cidr)
            .collect::<Vec<_>>()
            .join("\n");
        let _ = self.store.set_setting(LAST_SCAN, &setting);
        self.scan_subnets(ranges, confirmed, cx);
    }

    pub(super) fn submit_scan_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(range) = self.scan_picker.range.clone() {
            self.choose_scan_range(&range, window, cx);
        }
    }

    pub(super) fn close_scan_range(&mut self, cx: &mut Context<Self>) {
        self.scan_picker.range = None;
        self.scan_picker.error = None;
        if self.field == Some(Field::ScanRange) {
            self.field = Some(Field::ScanButton);
        }
        cx.notify();
    }

    pub(super) fn scan_range_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let range = self.scan_picker.range.as_deref()?;
        let palette = self.palette;
        Some(dialog(
            palette,
            "Scan an address range",
            420.,
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child("Enter an IPv4 address or CIDR range.")
                .child(self.field("scan-cidr", Field::ScanRange, range, "192.168.1.0/24", cx))
                .children(self.scan_picker.error.as_deref().map(error_line))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            button(palette, "cancel-range", "Cancel", false)
                                .on_click(cx.listener(|this, _, _, cx| this.close_scan_range(cx))),
                        )
                        .child(button(palette, "confirm-range", "Scan", true).on_click(
                            cx.listener(|this, _, window, cx| this.submit_scan_range(window, cx)),
                        )),
                ),
            cx.listener(|this, _, _, cx| this.close_scan_range(cx)),
        ))
    }
}
