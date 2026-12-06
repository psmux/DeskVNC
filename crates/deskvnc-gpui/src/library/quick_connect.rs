use gpui::{deferred, div, prelude::*, px, rgb, AnyElement, Context, ScrollHandle, Window};
use remote_core::{ConnectOptions, ProtocolKind};
use remote_session::target::{format_target, parse_connect_target, preset_protocol, ConnectTarget};
use vnc_store::{normalize_address, HostProfile, Store};

use crate::icons::icon;

use super::{
    catalog::matches_query,
    catalog_view::menu_panel,
    tabs::{Origin, Target},
    view::button,
    Field, Library,
};

const HISTORY: &str = "gpui-quick-connect-history";
const AUTO_SAVE: &str = "gpui-auto-save-hosts";
const MAX_RECENTS: usize = 8;

pub(super) struct QuickConnect {
    recents: Vec<String>,
    pub open: bool,
    selected: Option<usize>,
    scroll: ScrollHandle,
    override_kind: Option<ProtocolKind>,
    attempted: bool,
    pub auto_save: bool,
}

impl QuickConnect {
    pub fn load(store: &Store) -> Self {
        let setting = |key| store.get_setting(key).ok().flatten();
        Self {
            recents: setting(HISTORY)
                .unwrap_or_default()
                .lines()
                .take(MAX_RECENTS)
                .map(str::to_owned)
                .collect(),
            open: false,
            selected: None,
            scroll: ScrollHandle::new(),
            override_kind: None,
            attempted: false,
            auto_save: setting(AUTO_SAVE).as_deref() != Some("false"),
        }
    }

    pub fn edited(&mut self) {
        self.open = true;
        self.selected = None;
        self.override_kind = None;
        self.attempted = false;
    }
}

#[derive(Clone)]
enum Destination {
    Saved(String),
    Nearby(String),
    Address(String),
}

struct Suggestion {
    label: String,
    detail: String,
    kind: ProtocolKind,
    destination: Destination,
    icon: &'static str,
}

impl Library {
    pub(super) fn set_auto_save_hosts(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let result = self
            .store
            .set_setting(AUTO_SAVE, if enabled { "true" } else { "false" });
        if result.is_ok() {
            self.quick.auto_save = enabled;
        }
        self.set_result(result.map_err(Into::into), cx);
    }

    fn matching_saved(&self, target: &ConnectTarget<'_>) -> Option<&HostProfile> {
        let address = normalize_address(&target.address);
        self.hosts.iter().find(|host| {
            target
                .protocol
                .is_none_or(|kind| host.protocol_kind() == Some(kind))
                && (!target.explicit_port || host.port == target.port)
                && normalize_address(&host.address) == address
        })
    }

    fn resolve_quick_kind(
        &self,
        target: &ConnectTarget<'_>,
        saved: Option<&HostProfile>,
    ) -> ProtocolKind {
        saved
            .and_then(HostProfile::protocol_kind)
            .or(self.quick.override_kind)
            .or(target.protocol)
            .unwrap_or_else(|| preset_protocol(target.port))
    }

    pub(super) fn connect_address(
        &mut self,
        address: &str,
        pane: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let target = parse_connect_target(address, None)?;
        if let Some(profile) = self.matching_saved(&target).cloned() {
            return self.start_host_in(&profile, pane, window, cx);
        }
        let protocol = target
            .protocol
            .unwrap_or_else(|| preset_protocol(target.port));
        self.connect_target(&target, protocol, pane, window, cx)
    }

    fn connect_target(
        &mut self,
        target: &ConnectTarget<'_>,
        protocol: ProtocolKind,
        pane: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let address = target.address.to_string();
        let port = target.port_for(protocol);
        let mut options = match protocol {
            ProtocolKind::GameStream => {
                super::connect_options::gamestream_options(&address, port, window)
            }
            ProtocolKind::Vnc => super::connect_options::quick_vnc(&address, port),
            ProtocolKind::Rdp => ConnectOptions::rdp(&address, port),
            ProtocolKind::Ssh => ConnectOptions::ssh(&address, port),
            ProtocolKind::Boundary => {
                let mut options = ConnectOptions::boundary(&address);
                options.port = port;
                options
            }
            other => anyhow::bail!(
                "{} connections are unavailable in this build.",
                protocol_label(other)
            ),
        };
        if protocol == ProtocolKind::Rdp {
            let settings = self.store.rdp_defaults()?;
            *options.rdp_mut() = settings.options;
            options.rdp_mut().redirect_clipboard = settings.clipboard;
            super::connect_options::prepare_rdp(&mut options, window, &self.store);
        }
        options.credentials.username = target.username.map(str::to_owned);
        let origin = if pane.is_none() && self.quick.auto_save {
            Origin::Quick
        } else {
            Origin::Unsaved
        };
        self.start_viewer(address, options, origin, pane, window, cx)
    }

    pub(super) fn quick_connect(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let raw = self.quick_connect.trim().to_owned();
        if raw.is_empty() {
            return Ok(());
        }
        let target = match parse_connect_target(&raw, None) {
            Ok(target) => target,
            Err(error) => {
                self.quick.attempted = true;
                return Err(error.into());
            }
        };
        let saved = self.matching_saved(&target).cloned();
        let protocol = self.resolve_quick_kind(&target, saved.as_ref());
        if let Some(saved) = saved {
            self.start_host(&saved, window, cx)?;
        } else {
            self.connect_target(&target, protocol, None, window, cx)?;
            self.remember_target(
                format_target(
                    protocol,
                    &target.address,
                    target.port_for(protocol),
                    target.username,
                ),
                cx,
            );
        }
        self.reset_quick();
        Ok(())
    }

    fn remember_target(&mut self, text: String, cx: &mut Context<Self>) {
        self.quick.recents.retain(|entry| entry != &text);
        self.quick.recents.insert(0, text);
        self.quick.recents.truncate(MAX_RECENTS);
        if let Err(error) = self
            .store
            .set_setting(HISTORY, &self.quick.recents.join("\n"))
        {
            self.show_notice(
                super::overlays::NoticeKind::Error,
                format!("Could not save connection history: {error}"),
                false,
                cx,
            );
        }
    }

    fn reset_quick(&mut self) {
        self.quick_connect.clear();
        self.quick.edited();
        self.quick.open = false;
        if self.field == Some(Field::QuickConnect) {
            self.field = None;
        }
    }

    pub(super) fn quick_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "up" | "down" => {
                let size = self.quick_suggestions().len();
                self.quick.open = size > 0;
                self.quick.selected = if size == 0 {
                    None
                } else if key == "up" {
                    Some(
                        self.quick
                            .selected
                            .map_or(size - 1, |index| index.saturating_sub(1)),
                    )
                } else {
                    Some(
                        self.quick
                            .selected
                            .map_or(0, |index| index + 1)
                            .min(size - 1),
                    )
                };
                if let Some(index) = self.quick.selected {
                    self.quick.scroll.scroll_to_item(index);
                }
            }
            "escape" => {
                if self.quick.open && !self.quick_suggestions().is_empty() {
                    self.quick.open = false;
                    self.quick.selected = None;
                } else {
                    self.reset_quick();
                }
            }
            "enter" | "return" => {
                if self.quick.open {
                    if let Some(entry) = self
                        .quick
                        .selected
                        .and_then(|index| self.quick_suggestions().into_iter().nth(index))
                    {
                        self.run_suggestion(entry.destination, window, cx);
                        return true;
                    }
                }
                let result = self.quick_connect(window, cx);
                self.set_result(result, cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn quick_suggestions(&self) -> Vec<Suggestion> {
        let raw = self.quick_connect.trim();
        let query = raw.to_lowercase();
        let mut suggestions = Vec::new();
        let mut saved_id = None;
        if let Ok(target) = parse_connect_target(raw, None) {
            let saved = self.matching_saved(&target);
            let kind = self.resolve_quick_kind(&target, saved);
            let port = target.port_for(kind);
            let formatted = format_target(kind, &target.address, port, target.username);
            let (label, destination, detail) = match saved {
                Some(host) => {
                    saved_id = Some(host.id.as_str());
                    (
                        format!("Connect to {}", host.friendly_name),
                        Destination::Saved(host.id.clone()),
                        "saved host".to_owned(),
                    )
                }
                None => (
                    format!("Connect to {formatted}"),
                    Destination::Address(formatted),
                    if port == kind.default_port() {
                        String::new()
                    } else {
                        format!("port {port}")
                    },
                ),
            };
            suggestions.push(Suggestion {
                label,
                detail,
                kind,
                destination,
                icon: "monitor",
            });
        }
        if !query.is_empty() {
            for host in self
                .hosts
                .iter()
                .filter(|host| Some(host.id.as_str()) != saved_id && matches_query(host, &query))
                .take(4)
            {
                if let Some(kind) = host.protocol_kind() {
                    suggestions.push(Suggestion {
                        label: host.friendly_name.clone(),
                        detail: format_target(kind, &host.address, host.port, None),
                        kind,
                        destination: Destination::Saved(host.id.clone()),
                        icon: "monitor",
                    });
                }
            }
            for host in self
                .catalog
                .nearby
                .iter()
                .filter(|host| matches_query(host, &query))
                .filter(|host| {
                    !self.hosts.iter().any(|saved| {
                        saved.port == host.port
                            && normalize_address(&saved.address) == normalize_address(&host.address)
                    })
                })
                .take(3)
            {
                if let Some(kind) = host.protocol_kind() {
                    suggestions.push(Suggestion {
                        label: host.friendly_name.clone(),
                        detail: format_target(kind, &host.address, host.port, None),
                        kind,
                        destination: Destination::Nearby(host.id.clone()),
                        icon: "bolt",
                    });
                }
            }
        }
        for recent in self
            .quick
            .recents
            .iter()
            .filter(|recent| recent.as_str() != raw && recent.to_lowercase().contains(&query))
            .take(5)
        {
            if let Ok(target) = parse_connect_target(recent, None) {
                suggestions.push(Suggestion {
                    label: recent.clone(),
                    detail: "recent".into(),
                    kind: target
                        .protocol
                        .unwrap_or_else(|| preset_protocol(target.port)),
                    destination: Destination::Address(recent.clone()),
                    icon: "clock",
                });
            }
        }
        suggestions
    }

    fn run_suggestion(
        &mut self,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = match destination {
            Destination::Saved(id) => self
                .hosts
                .iter()
                .find(|host| host.id == id)
                .cloned()
                .map_or_else(
                    || Err(anyhow::anyhow!("Host profile was removed.")),
                    |host| self.start_host(&host, window, cx),
                ),
            Destination::Nearby(id) => {
                let Some(host) = self
                    .catalog
                    .nearby
                    .iter()
                    .find(|host| host.id == id)
                    .cloned()
                else {
                    self.set_result(
                        Err(anyhow::anyhow!("The computer is no longer nearby.")),
                        cx,
                    );
                    return;
                };
                let result = self.start_host(&host, window, cx);
                if result.is_ok() {
                    if let Some(kind) = host.protocol_kind() {
                        self.remember_target(
                            format_target(kind, &host.address, host.port, None),
                            cx,
                        );
                    }
                }
                result
            }
            Destination::Address(text) => {
                let result = parse_connect_target(&text, None)
                    .map_err(Into::into)
                    .and_then(|target| {
                        let kind = target
                            .protocol
                            .unwrap_or_else(|| preset_protocol(target.port));
                        self.connect_target(&target, kind, None, window, cx)
                    });
                if result.is_ok() {
                    self.remember_target(text, cx);
                }
                result
            }
        };
        if result.is_ok() {
            self.reset_quick();
        }
        self.set_result(result, cx);
    }

    pub(super) fn quick_connect_bar(&self, width: f32, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let address_hint = match (width < 1050., cfg!(target_os = "macos")) {
            (true, true) => "Address (Cmd+T)",
            (true, false) => "Address (Ctrl+T)",
            (false, true) => {
                "Connect to an address, e.g. 192.168.1.20:1 or rdp://frontdesk (Cmd+T)"
            }
            (false, false) => {
                "Connect to an address, e.g. 192.168.1.20:1 or rdp://frontdesk (Ctrl+T)"
            }
        };
        let raw = self.quick_connect.trim();
        let parsed = parse_connect_target(raw, None);
        let protocol = parsed.as_ref().ok().map(|target| {
            let saved = self.matching_saved(target);
            (self.resolve_quick_kind(target, saved), saved.is_none())
        });
        let mut suggestions = if self.quick.open && self.field == Some(Field::QuickConnect) {
            self.quick_suggestions()
        } else {
            Vec::new()
        };
        let show_suggestions = !suggestions.is_empty();
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .h(px(45.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(palette.outline))
            .bg(rgb(palette.canvas))
            .child(
                button(palette, "help-someone", "Help someone", false)
                    .on_click(cx.listener(|this, _, window, cx| this.open_help(window, cx))),
            )
            .child(
                button(palette, "get-help", "Get help", false)
                    .on_click(cx.listener(|this, _, window, cx| this.open_support(window, cx))),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(576.))
                    .child(self.field(
                        "quick",
                        Field::QuickConnect,
                        &self.quick_connect,
                        address_hint,
                        cx,
                    ))
                    .children(show_suggestions.then(|| {
                        deferred(
                            menu_panel(palette).left_0().right_0().top(px(32.)).child(
                                div()
                                    .id("quick-suggestions")
                                    .max_h(px(320.))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.quick.scroll)
                                    .children(suggestions.drain(..).enumerate().map(
                                        |(index, suggestion)| {
                                            let destination = suggestion.destination;
                                            let selected = self.quick.selected == Some(index);
                                            div()
                                                .id(("quick-suggestion", index))
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .p_2()
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .when(selected, |row| row.bg(rgb(palette.selected)))
                                                .hover(|row| row.bg(rgb(palette.selected)))
                                                .child(icon(
                                                    suggestion.icon,
                                                    13.,
                                                    palette.secondary,
                                                ))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .child(suggestion.label),
                                                )
                                                .child(
                                                    div()
                                                        .text_color(rgb(palette.accent))
                                                        .child(protocol_label(suggestion.kind)),
                                                )
                                                .child(
                                                    div()
                                                        .text_color(rgb(palette.secondary))
                                                        .truncate()
                                                        .child(suggestion.detail),
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.run_suggestion(
                                                            destination.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                        },
                                    )),
                            ),
                        )
                        .with_priority(2)
                    })),
            )
            .child(
                button(
                    palette,
                    "quick-protocol",
                    protocol.map_or("VNC", |(kind, _)| protocol_label(kind)),
                    false,
                )
                .w(px(76.))
                .when(protocol.is_none(), |button| {
                    button.opacity(0.).cursor_default()
                })
                .when_some(
                    protocol.filter(|(_, flip)| *flip),
                    |button, (kind, _)| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.quick.override_kind = Some(match kind {
                                ProtocolKind::Vnc => ProtocolKind::Rdp,
                                ProtocolKind::Rdp => ProtocolKind::Ssh,
                                ProtocolKind::Ssh => ProtocolKind::Boundary,
                                ProtocolKind::Boundary => ProtocolKind::GameStream,
                                _ => ProtocolKind::Vnc,
                            });
                            this.quick.selected = None;
                            cx.notify();
                        }))
                    },
                ),
            )
            .child(
                button(palette, "connect", "Connect", false)
                    .when(raw.is_empty(), |button| {
                        button.opacity(0.55).cursor_default()
                    })
                    .when(!raw.is_empty(), |button| {
                        button.on_click(cx.listener(|this, _, window, cx| {
                            let result = this.quick_connect(window, cx);
                            this.set_result(result, cx);
                        }))
                    }),
            )
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(if self.quick.attempted {
                        0xffa4a4
                    } else {
                        palette.secondary
                    }))
                    .child(
                        if let Some(error) = parsed.err().filter(|_| !raw.is_empty()) {
                            error.to_string()
                        } else if self.quick.auto_save {
                            "Saves to your Library once it connects".to_owned()
                        } else {
                            "Connects without saving anything".to_owned()
                        },
                    ),
            )
            .into_any_element()
    }
}

fn protocol_label(protocol: ProtocolKind) -> &'static str {
    match protocol {
        ProtocolKind::Vnc => "VNC",
        ProtocolKind::Rdp => "RDP",
        ProtocolKind::Ssh => "SSH",
        ProtocolKind::GameStream => "GameStream",
        ProtocolKind::Boundary => "Boundary",
        other => other.as_str(),
    }
}
