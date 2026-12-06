use std::time::Duration;

use gpui::{div, prelude::*, px, rgb, rgba, AnyElement, Context, Div, Window};
use remote_core::SessionState;

use super::{metrics_overlay::encoding_name, overlays::dialog, view::button, Library};
use crate::viewer::Viewer;

impl Library {
    pub(super) fn session_status(
        &self,
        viewer: &Viewer,
        interactive: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let presentation = &viewer.presentation;
        let palette = self.palette;
        let name = viewer.desktop_name();
        let center = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .occlude();
        let card = div()
            .max_w_full()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(palette.outline))
            .bg(rgb(palette.surface))
            .shadow_lg();
        if presentation.closed || presentation.retrying {
            let retry = viewer.can_retry();
            let security_settings = matches!(&presentation.facts.state,
                SessionState::Disconnected { reason, symbol, .. }
                    if opens_security_settings(reason, symbol.as_deref()));
            let (title, reason) = match &presentation.facts.state {
                SessionState::Reconnecting {
                    attempt,
                    next_retry_ms,
                    reason,
                } if !presentation.closed => {
                    let left = Duration::from_millis(*next_retry_ms)
                        .saturating_sub(presentation.state_since.elapsed());
                    let countdown = if left.is_zero() {
                        "retrying now".to_owned()
                    } else {
                        format!("retrying in {}s", left.as_millis().div_ceil(1000).max(1))
                    };
                    (
                        format!("Reconnecting to {name}… attempt {attempt} · {countdown}"),
                        reason.as_str(),
                    )
                }
                SessionState::Disconnected { reason, .. } => {
                    (format!("Disconnected from {name}"), reason.as_str())
                }
                _ => (
                    format!("Disconnected from {name}"),
                    presentation.status.as_str(),
                ),
            };
            let close = if presentation.closed {
                "Close"
            } else {
                "Disconnect"
            };
            let retry_label = if presentation.closed {
                "Reconnect"
            } else {
                "Retry now"
            };
            return Some(
                center
                    .bg(rgba(0x00000088))
                    .child(
                        card.w(px(384.))
                            .child(div().text_size(px(14.)).child(title))
                            .children((!reason.is_empty()).then(|| {
                                div()
                                    .text_color(rgb(palette.secondary))
                                    .child(reason.to_owned())
                            }))
                            .when(interactive, |card| {
                                card.when(security_settings, |card| {
                                    if let Some(id) = viewer.profile_id.clone() {
                                        card.child(
                                            button(palette, "session-edit-security", "Open this computer's security settings", false)
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    match this.store.get_host(&id) {
                                                        Ok(Some(host)) => {
                                                            this.edit_host(Some(host), window, cx);
                                                            if let Some(editor) = this.editor.as_mut() {
                                                                editor.advanced = true;
                                                            }
                                                            cx.notify();
                                                        }
                                                        Ok(None) => this.set_result(Err(anyhow::anyhow!("The saved computer was removed.")), cx),
                                                        Err(error) => this.set_result(Err(error.into()), cx),
                                                    }
                                                })),
                                        )
                                    } else {
                                        card.child(
                                            div().text_color(rgb(palette.secondary))
                                                .child("Save this computer to your library to change its security settings."),
                                        )
                                    }
                                }).child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap_2()
                                        .child(
                                            button(palette, "session-status-close", close, !retry)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.close_viewer(window, cx)
                                                })),
                                        )
                                        .when(retry, |actions| {
                                            actions.child(
                                                button(
                                                    palette,
                                                    "session-status-retry",
                                                    retry_label,
                                                    true,
                                                )
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    let result = this.retry_viewer(window, cx);
                                                    this.set_result(result, cx);
                                                })),
                                            )
                                        }),
                                )
                            }),
                    )
                    .into_any_element(),
            );
        }
        let stage = match &presentation.facts.state {
            SessionState::Idle => None,
            SessionState::Resolving => Some(0),
            SessionState::Connecting => Some(1),
            SessionState::Authenticating { .. } => Some(2),
            SessionState::Negotiating => Some(3),
            SessionState::Connected
                if matches!(
                    viewer.kind(),
                    remote_core::ProtocolKind::Ssh | remote_core::ProtocolKind::Boundary
                ) && !matches!(
                    presentation.status.as_str(),
                    "Connected" | "Waiting for the first frame"
                ) =>
            {
                return Some(
                    div()
                        .absolute()
                        .bottom_3()
                        .left_3()
                        .right_3()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .max_w_full()
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .bg(rgb(palette.surface))
                                .text_color(rgb(palette.secondary))
                                .child(presentation.status.clone()),
                        )
                        .into_any_element(),
                );
            }
            _ => return None,
        };
        Some(
            center
                .bg(rgb(palette.canvas))
                .child(
                    card.w(px(320.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .child(format!("Connecting to {name}")),
                        )
                        .child(
                            div().flex().flex_col().gap_1().children(
                                ["Resolving", "Connecting", "Authenticating", "Negotiating"]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(index, label)| {
                                        let current = stage == Some(index);
                                        let color = match stage {
                                            Some(stage) if index < stage => 0x4ab477,
                                            Some(stage) if index == stage => palette.accent,
                                            _ => palette.inset,
                                        };
                                        let label = match &presentation.facts.state {
                                            SessionState::Authenticating { .. } if current && viewer.kind() == remote_core::ProtocolKind::GameStream => presentation.status.clone(),
                                            SessionState::Authenticating { method } if current => {
                                                format!(
                                                    "Authenticating ({})",
                                                    auth_method_label(method)
                                                )
                                            }
                                            _ => label.to_owned(),
                                        };
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .text_color(rgb(if current {
                                                palette.primary
                                            } else {
                                                palette.secondary
                                            }))
                                            .child(div().size(px(6.)).rounded_full().bg(rgb(color)))
                                            .child(label)
                                    }),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn track_reconnect_status(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.reconnect_tick = None;
        let Some(id) = self.tabs.active_session_id() else {
            return;
        };
        let Some(presentation) = self.viewer().map(|viewer| &viewer.presentation) else {
            return;
        };
        let SessionState::Reconnecting { next_retry_ms, .. } = presentation.facts.state else {
            return;
        };
        if !presentation.retrying {
            return;
        }
        let started = presentation.state_since;
        let delay = Duration::from_millis(next_retry_ms);
        self.reconnect_tick = Some(cx.spawn_in(window, async move |entity, async_cx| {
            while started.elapsed() < delay {
                async_cx
                    .background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let keep_ticking = async_cx.update(|_, app| {
                    entity.update(app, |view, cx| {
                        let same_attempt = view.tabs.active_session_id() == Some(id)
                            && view.viewer().is_some_and(|viewer| {
                                viewer.presentation.retrying
                                    && viewer.presentation.state_since == started
                            });
                        if same_attempt {
                            cx.notify();
                        }
                        same_attempt
                    })
                });
                if !matches!(keep_ticking, Ok(Ok(true))) {
                    break;
                }
            }
        }));
    }

    pub(super) fn connection_info_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.connection_info {
            return None;
        }
        let viewer = self.viewer()?;
        let palette = self.palette;
        Some(dialog(
            palette,
            "Connection Info",
            380.,
            self.connection_details(viewer).p_4(),
            cx.listener(|this, _, _, cx| {
                this.connection_info = false;
                cx.notify();
            }),
        ))
    }

    pub(super) fn connection_details(&self, viewer: &Viewer) -> Div {
        let palette = self.palette;
        let row = |label: &'static str, text: String| -> Div {
            div()
                .flex()
                .justify_between()
                .gap_2()
                .child(div().text_color(rgb(palette.secondary)).child(label))
                .child(text)
        };
        let details = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().truncate().child(viewer.desktop_name().to_owned()))
            .children(
                viewer
                    .presentation
                    .screen_mode
                    .as_ref()
                    .and_then(|mode| match mode {
                        remote_core::VncScreenMode::Standard { reason: Some(why) } => {
                            Some(div().child(why.clone()))
                        }
                        _ => None,
                    }),
            )
            .children(viewer.presentation.boundary_route.map(|direct| {
                row(
                    "Route",
                    if direct {
                        "Direct".to_owned()
                    } else {
                        "Through an iroh relay".to_owned()
                    },
                )
            }));
        let Some(sample) = viewer.presentation.metrics else {
            return details.child(
                div()
                    .text_color(rgb(palette.secondary))
                    .child("Statistics arrive once the session reports them."),
            );
        };
        let wire = sample.wire;
        details
            .child(row(
                "Latency",
                if wire.rtt_ms > 0. {
                    format!("{:.0} ms", wire.rtt_ms)
                } else {
                    "–".to_owned()
                },
            ))
            .child(row("Throughput", format_throughput(wire.throughput_bps)))
            .child(row("Frame rate", format!("{:.0} fps", wire.fps)))
            .child(row("Decode", format!("{:.1} ms", wire.decode_ms)))
            .child(row("Encoding", encoding_name(wire.current_encoding)))
            .child(row(
                "Received",
                format!("{:.1} MB", wire.bytes_received as f64 / 1e6),
            ))
    }
}

fn format_throughput(bps: f64) -> String {
    if bps >= 1e9 {
        format!("{:.1} Gb/s", bps / 1e9)
    } else if bps >= 1e6 {
        format!("{:.1} Mb/s", bps / 1e6)
    } else if bps >= 1e3 {
        format!("{:.0} kb/s", bps / 1e3)
    } else {
        format!("{bps:.0} b/s")
    }
}

fn auth_method_label(method: &str) -> &str {
    match method {
        "nla-ntlm" => "CredSSP, NTLM",
        "nla-kerberos" => "CredSSP, Kerberos",
        "tls" => "TLS only, no network level authentication",
        _ => method,
    }
}

fn opens_security_settings(reason: &str, symbol: Option<&str>) -> bool {
    let reason = reason.to_ascii_lowercase();
    matches!(symbol, Some("legacy-tls-required" | "nla-refused"))
        || reason.contains("legacy-tls-required")
        || reason.contains("nla-refused")
        || reason.contains("would not accept network level authentication")
}
