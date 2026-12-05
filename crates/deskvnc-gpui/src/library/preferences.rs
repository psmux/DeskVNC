use gpui::{div, point, prelude::*, px, relative, rgb, AnyElement, Context, FontWeight, Window};
use remote_core::AppleEncodingPreference;

use super::{
    controls::switch, onboarding::Theme, overlays::dialog_backdrop, scrollbar::vertical_scrollbar,
    session_windows::WindowMode, view::button, Library,
};
use crate::icons::icon;

const PREFERENCES_WIDTH: f32 = 760.;
const PREFERENCES_HEIGHT: f32 = 560.;
const APPLE_SCREEN_ENCODING: &str = "apple_screen_encoding";

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Preferences {
    #[default]
    General,
    Appearance,
    Connections,
    Session,
    Input,
    Security,
    Network,
    Updates,
}

impl Preferences {
    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Connections => "Connections",
            Self::Session => "Session",
            Self::Input => "Input",
            Self::Security => "Security",
            Self::Network => "Network",
            Self::Updates => "Updates",
        }
    }
}

impl Library {
    pub(super) fn preference(&self, key: &str, default: bool) -> bool {
        self.store
            .get_setting(key)
            .ok()
            .flatten()
            .map_or(default, |value| value == "true")
    }

    pub(super) fn preference_toggle(
        &self,
        key: &'static str,
        label: &'static str,
        default: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        switch(self.palette, key, label, self.preference(key, default)).on_click(cx.listener(
            move |this, _, _, cx| {
                let on = !this.preference(key, default);
                let result = this
                    .store
                    .set_setting(key, if on { "true" } else { "false" });
                if result.is_ok() {
                    if key == "mdnsEnabled" {
                        this.set_mdns_browsing(on);
                    }
                    if key == "boundary_never_relay" {
                        cx.global::<super::Boundary>().0.set_never_relay(on);
                    }
                }
                this.set_result(result.map_err(Into::into), cx);
            },
        ))
    }

    pub(super) fn open_preferences(&mut self, cx: &mut Context<Self>) {
        self.release_viewer_input(cx);
        self.catalog.menu = None;
        self.preferences = Some(Preferences::General);
        self.preferences_scroll.set_offset(point(px(0.), px(0.)));
        self.field = None;
        cx.notify();
    }

    pub(super) fn preferences_dialog(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let current = self.preferences?;
        let palette = self.palette;
        let viewport = window.viewport_size();
        let width = px(PREFERENCES_WIDTH).min((viewport.width - px(32.)).max(px(0.)));
        let height = px(PREFERENCES_HEIGHT).min((viewport.height - px(32.)).max(px(0.)));
        let sidebar = div()
            .id("preferences-sections")
            .flex_shrink_0()
            .w(px(176.))
            .max_w(relative(0.42))
            .h_full()
            .overflow_hidden()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(rgb(palette.outline))
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .children(
                [
                    Preferences::General,
                    Preferences::Appearance,
                    Preferences::Connections,
                    Preferences::Session,
                    Preferences::Input,
                    Preferences::Security,
                    Preferences::Network,
                    Preferences::Updates,
                ]
                .map(|page| {
                    button(palette, page.label(), page.label(), current == page)
                        .justify_start()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.preferences == Some(page) {
                                return;
                            }
                            this.preferences = Some(page);
                            this.preferences_scroll.set_offset(point(px(0.), px(0.)));
                            if page == Preferences::Security {
                                this.refresh_credential_backend(cx);
                            }
                            cx.notify();
                        }))
                }),
            );
        let content = match current {
            Preferences::General => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.preference_toggle(
                    "confirmDisconnect",
                    "Confirm before disconnecting",
                    true,
                    cx,
                ))
                .child(self.preference_toggle("captureThumbs", "Capture thumbnails", true, cx))
                .child(self.preference_toggle("compact", "Compact library density", false, cx))
                .child(
                    switch(
                        palette,
                        "prefs-live-previews",
                        "Show live previews on tiles",
                        self.catalog.live_previews,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_live_previews(!this.catalog.live_previews, cx)
                    })),
                )
                .child(
                    switch(
                        palette,
                        "prefs-save-hosts",
                        "Save computers I connect to",
                        self.quick.auto_save,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_auto_save_hosts(!this.quick.auto_save, cx)
                    })),
                ),
            Preferences::Appearance => div().flex().flex_col().gap_2().child("Theme").child(
                div().flex().gap_2().children(
                    [
                        (Theme::System, "System"),
                        (Theme::Light, "Light"),
                        (Theme::Dark, "Dark"),
                    ]
                    .map(|(theme, label)| {
                        button(palette, label, label, *cx.global::<Theme>() == theme).on_click(
                            cx.listener(move |this, _, _, cx| this.select_theme(theme, cx)),
                        )
                    }),
                ),
            ),
            Preferences::Connections => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    switch(
                        palette,
                        "prefs-session-tabs",
                        "Show sessions as tabs in one window",
                        self.window_mode == WindowMode::Tabs,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        let mode = if this.window_mode == WindowMode::Tabs {
                            WindowMode::Windows
                        } else {
                            WindowMode::Tabs
                        };
                        this.set_window_mode(mode, cx);
                    })),
                )
                .child(self.preference_toggle(
                    "allow_multiple_sessions_per_host",
                    "Allow more than one session per computer",
                    false,
                    cx,
                ))
                .child(self.preference_toggle(
                    "lossless_refresh",
                    "Sharpen the picture when motion stops",
                    true,
                    cx,
                ))
                .child(self.preference_toggle(
                    "reconnectForever",
                    "Reconnect until I close the window",
                    true,
                    cx,
                ))
                .child(self.apple_screen_encoding(cx))
                .child(self.rdp_defaults_view(cx)),
            Preferences::Session => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.preference_toggle(
                    "hideToolbar",
                    "Hide the floating toolbar",
                    false,
                    cx,
                ))
                .child(self.view_defaults_controls(cx)),
            Preferences::Input => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.preference_toggle(
                    "naturalScroll",
                    "Natural scroll direction",
                    true,
                    cx,
                ))
                .child(self.preference_toggle(
                    "showRemoteCursor",
                    "Show the Remote Pointer",
                    true,
                    cx,
                ))
                .child(self.local_pointer_preferences(cx)),
            Preferences::Security => div()
                .flex()
                .flex_col()
                .gap_2()
                .child("Credential storage")
                .child(match self.credential_backend {
                    Some(vnc_store::CredentialBackend::OsKeychain) => "System keychain",
                    Some(vnc_store::CredentialBackend::EncryptedFile) => {
                        "Encrypted file · Unlocked"
                    }
                    Some(vnc_store::CredentialBackend::Locked) => "Encrypted file · Locked",
                    None => "Checking credential storage…",
                })
                .when(
                    self.credential_backend == Some(vnc_store::CredentialBackend::Locked),
                    |content| {
                        content.child(
                            button(
                                palette,
                                "prefs-unlock",
                                if self.credential_store.vault_exists() {
                                    "Unlock saved passwords"
                                } else {
                                    "Choose a master password"
                                },
                                false,
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.request_unlock(window, cx)),
                            ),
                        )
                    },
                )
                .child(self.saved_credentials_view(cx)),
            Preferences::Network => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.preference_toggle(
                    "probe_other_services",
                    "Look up computer names",
                    true,
                    cx,
                ))
                .child(self.preference_toggle(
                    "probe_rdp",
                    "Look for Remote Desktop servers while scanning",
                    true,
                    cx,
                ))
                .child(self.preference_toggle(
                    "mdnsEnabled",
                    "Discover computers automatically",
                    true,
                    cx,
                ))
                .child(self.preference_toggle(
                    "boundary_never_relay",
                    "Never use relays",
                    false,
                    cx,
                )),
            Preferences::Updates => self.update_preferences(cx),
        };
        Some(
            dialog_backdrop()
                .child(
                    div()
                        .w(width)
                        .h(height)
                        .flex()
                        .overflow_hidden()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(palette.outline))
                        .bg(rgb(palette.surface))
                        .shadow_lg()
                        .child(sidebar)
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .flex_shrink_0()
                                        .px_5()
                                        .py_2()
                                        .border_b_1()
                                        .border_color(rgb(palette.outline))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(15.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(current.label()),
                                        )
                                        .child(
                                            div()
                                                .id("close-preferences")
                                                .p_2()
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .hover(|style| style.bg(rgb(palette.selected)))
                                                .child(icon("close", 16., palette.secondary))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.close_preferences(window, cx);
                                                })),
                                        ),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_h_0()
                                        .child(
                                            div()
                                                .id("preferences-content")
                                                .size_full()
                                                .overflow_hidden()
                                                .overflow_y_scroll()
                                                .track_scroll(&self.preferences_scroll)
                                                .p_5()
                                                .pr_6()
                                                .child(content),
                                        )
                                        .child(vertical_scrollbar(
                                            &self.preferences_scroll,
                                            palette.secondary,
                                        )),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn scroll_preferences(&self, key: &str, window: &mut Window) {
        let scroll = &self.preferences_scroll;
        let offset = scroll.offset();
        let bottom = -scroll.max_offset().height;
        let page = scroll.bounds().size.height;
        let y = match key {
            "home" => px(0.),
            "end" => bottom,
            "pageup" => (offset.y + page).min(px(0.)),
            "pagedown" => (offset.y - page).max(bottom),
            _ => return,
        };
        scroll.set_offset(point(offset.x, y));
        window.refresh();
    }

    fn local_pointer_preferences(&self, cx: &Context<Self>) -> gpui::Div {
        use crate::viewer::LocalCursor;
        let current = LocalCursor::from_setting(
            self.store
                .get_setting("localCursor")
                .ok()
                .flatten()
                .as_deref(),
        );
        div().flex().flex_col().gap_1().child("My pointer").child(
            div().flex().flex_wrap().gap_1().children(
                [
                    (LocalCursor::Standard, "Standard arrow"),
                    (LocalCursor::Dot, "Dot"),
                    (LocalCursor::Hidden, "Hidden"),
                ]
                .map(|(mode, label)| {
                    button(self.palette, label, label, mode == current).on_click(
                        cx.listener(move |this, _, _, cx| this.set_local_cursor(mode, cx)),
                    )
                }),
            ),
        )
    }

    pub(super) fn close_preferences(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.preferences = None;
        self.reset_tab_focus(window, cx);
        cx.notify();
    }

    pub(super) fn apple_encoding_preference(&self) -> anyhow::Result<AppleEncodingPreference> {
        Ok(self
            .store
            .get_setting(APPLE_SCREEN_ENCODING)?
            .as_deref()
            .and_then(AppleEncodingPreference::parse)
            .unwrap_or(AppleEncodingPreference::Auto))
    }

    fn apple_screen_encoding(&self, cx: &Context<Self>) -> gpui::Div {
        let current = self
            .apple_encoding_preference()
            .unwrap_or(AppleEncodingPreference::Auto);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_2()
            .child("Apple Screen Sharing · Standard")
            .child(
                div().flex().flex_wrap().gap_1().children(
                    [
                        ("auto", "Auto", AppleEncodingPreference::Auto),
                        ("zlib", "Full (Zlib)", AppleEncodingPreference::ZlibFirst),
                        ("thousands", "Thousands", AppleEncodingPreference::Thousands),
                    ]
                    .map(|(value, label, preference)| {
                        button(self.palette, value, label, current == preference).on_click(
                            cx.listener(move |this, _, _, cx| {
                                let result = this.store.set_setting(APPLE_SCREEN_ENCODING, value);
                                this.set_result(result.map_err(Into::into), cx);
                            }),
                        )
                    }),
                ),
            )
    }

    fn rdp_defaults_view(&self, cx: &Context<Self>) -> gpui::Div {
        let palette = self.palette;
        let current = self
            .store
            .get_setting("rdp_default_resolution")
            .ok()
            .flatten();
        let current = current.as_deref().unwrap_or("follow-window");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_2()
            .child(div().text_lg().child("Remote Desktop defaults"))
            .child(self.preference_toggle(
                "rdp_default_multi_monitor",
                "Use all my monitors",
                false,
                cx,
            ))
            .child(self.preference_toggle(
                "rdp_default_audio",
                "Play remote sound on this computer",
                true,
                cx,
            ))
            .child(self.preference_toggle(
                "rdp_default_redirect_clipboard",
                "Share my clipboard",
                true,
                cx,
            ))
            .child("Resolution for new Remote Desktop hosts")
            .child(
                div().flex().flex_wrap().gap_1().children(
                    [
                        ("follow-window", "Keep matching"),
                        ("window-at-connect", "Match when connecting"),
                        ("1280x720", "1280 × 720"),
                        ("1366x768", "1366 × 768"),
                        ("1600x900", "1600 × 900"),
                        ("1920x1080", "1920 × 1080"),
                        ("2560x1440", "2560 × 1440"),
                        ("3440x1440", "3440 × 1440"),
                        ("3840x2160", "3840 × 2160"),
                    ]
                    .map(|(value, label)| {
                        button(palette, value, label, current == value).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let result =
                                    this.store.set_setting("rdp_default_resolution", value);
                                this.set_result(result.map_err(Into::into), cx);
                            },
                        ))
                    }),
                ),
            )
    }

    fn view_defaults_controls(&self, cx: &Context<Self>) -> gpui::Div {
        use super::view_prefs::ViewPreferences;
        let current = self.view_defaults();
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_2()
            .child(div().text_lg().child("Defaults for new computers"))
            .child("Scaling")
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .children(ViewPreferences::choices().map(|(fit, label)| {
                        button(palette, label, label, current.fit() == fit).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let result =
                                    this.update_view_default(|settings| settings.set_fit(fit));
                                this.set_result(result, cx);
                            },
                        ))
                    })),
            )
            .child("Quality")
            .child(div().flex().gap_2().flex_wrap().children(
                ViewPreferences::quality_choices().map(|(quality, label)| {
                    button(palette, label, label, current.quality() == quality).on_click(
                        cx.listener(move |this, _, _, cx| {
                            let result =
                                this.update_view_default(|settings| settings.set_quality(quality));
                            this.set_result(result, cx);
                        }),
                    )
                }),
            ))
    }
}
