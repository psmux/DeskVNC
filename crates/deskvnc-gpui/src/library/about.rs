use gpui::{
    div, prelude::*, px, rgb, AnyElement, ClipboardItem, Context, FontWeight, Task, Window,
};

use super::{overlays::dialog, view::button, Library};

pub(super) const PROJECT_URL: &str = "https://github.com/psmux/DeskVNC";
pub(super) const CONTACT_URL: &str = "https://github.com/psmux";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const DESCRIBE: &str = env!("DESKVNC_GIT_DESCRIBE");
const COMMIT: &str = env!("DESKVNC_GIT_HASH");
const BRANCH: &str = env!("DESKVNC_GIT_BRANCH");
const DATE: &str = env!("DESKVNC_GIT_COMMIT_DATE");
const PROFILE: &str = env!("DESKVNC_BUILD_PROFILE");
const RUSTC: &str = env!("DESKVNC_RUSTC_VERSION");

#[derive(Default)]
pub(super) struct About {
    pub open: bool,
    help: bool,
    copied: Option<Task<()>>,
    system: Option<String>,
}

impl Library {
    pub(super) fn show_about(&mut self, cx: &mut Context<Self>) {
        self.release_viewer_input(cx);
        self.catalog.menu = None;
        self.about.open = true;
        self.about.help = false;
        self.about.copied = None;
        self.field = None;
        if self.about.system.is_none() {
            let info = os_info::get();
            self.about.system = Some(format!(
                "{} {} ({})",
                info.os_type(),
                info.version(),
                std::env::consts::ARCH
            ));
        }
        cx.notify();
    }

    fn copy_build_report(&mut self, cx: &mut Context<Self>) {
        let system = self.about.system.as_deref().unwrap_or("unknown");
        let dirty = dirty_label();
        cx.write_to_clipboard(ClipboardItem::new_string(format!(
            "```\nDeskVNCViewer {VERSION} ({DESCRIBE})\nCommit:  {COMMIT}\n         branch {BRANCH}, committed {DATE}{dirty}\nBuild:   {PROFILE} profile, GPUI 0.2.2, {RUSTC}\nSystem:  {system}\n```"
        )));
        self.about.copied = Some(cx.spawn(async move |entity, async_cx| {
            async_cx
                .background_executor()
                .timer(std::time::Duration::from_millis(2500))
                .await;
            let _ = entity.update(async_cx, |this, cx| {
                this.about.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn close_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.about.open = false;
        self.about.copied = None;
        self.reset_tab_focus(window, cx);
        cx.notify();
    }

    pub(super) fn about_dialog(&self, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let help = self.about.help;
        let content =
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .border_b_1()
                        .border_color(rgb(palette.outline))
                        .children([(false, "About"), (true, "Help")].map(|(tab, label)| {
                            div()
                                .id(label)
                                .px_3()
                                .py_2()
                                .cursor_pointer()
                                .border_b_2()
                                .border_color(rgb(if help == tab {
                                    palette.accent
                                } else {
                                    palette.surface
                                }))
                                .text_color(rgb(if help == tab {
                                    palette.primary
                                } else {
                                    palette.secondary
                                }))
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.about.help = tab;
                                    cx.notify();
                                }))
                        })),
                )
                .child(if help {
                    self.about_help(cx)
                } else {
                    self.about_build(cx)
                })
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button(
                                palette,
                                "about-project",
                                if help {
                                    "Full documentation"
                                } else {
                                    "Project page"
                                },
                                false,
                            )
                            .on_click(|_, _, cx| cx.open_url(PROJECT_URL)),
                        )
                        .when(!help, |row| {
                            row.child(
                                button(palette, "about-contact", "Contact developer", false)
                                    .on_click(|_, _, cx| cx.open_url(CONTACT_URL)),
                            )
                        })
                        .child(div().flex_1())
                        .child(button(palette, "about-done", "Close", true).on_click(
                            cx.listener(|this, _, window, cx| this.close_about(window, cx)),
                        )),
                );
        dialog(
            palette,
            "About DeskVNCViewer",
            560.,
            content,
            cx.listener(|this, _, window, cx| this.close_about(window, cx)),
        )
    }

    fn about_build(&self, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let system = self.about.system.as_deref().unwrap_or("unknown");
        div().flex().flex_col().gap_3()
            .child(div().child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("DeskVNCViewer"))
                .child("A fast, native remote desktop viewer for macOS, Windows and Linux.")
                .child(div().text_color(rgb(palette.secondary)).child(format!("Version {VERSION} ({DESCRIBE})"))))
            .child(div().flex().items_center().justify_between().child("Build")
                .child(button(palette, "about-copy", if self.about.copied.is_some() { "Copied" } else { "Copy report for a bug ticket" }, false)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_build_report(cx)))))
            .child(div().rounded_md().bg(rgb(palette.inset)).p_3().flex().flex_col().gap_1()
                .children([
                    ("Commit", format!("{}{}", env!("DESKVNC_GIT_HASH_SHORT"), dirty_label())),
                    ("Branch", format!("{BRANCH}, committed {DATE}")),
                    ("Toolchain", format!("{PROFILE} profile, GPUI 0.2.2, {RUSTC}")),
                    ("System", system.to_owned()),
                ].map(|(label, value)| {
                    div().flex().gap_2().child(div().w(px(70.)).flex_shrink_0().text_color(rgb(palette.secondary)).child(label)).child(value)
                })))
            .child(div().text_color(rgb(palette.secondary)).child("Please include the copied block when reporting an issue. It identifies this build."))
            .child(div().rounded_md().bg(rgb(palette.inset)).p_3().flex().flex_col().gap_1()
                .child("Developed by psmux")
                .child(div().flex().gap_2().child("Contact").child(div().id("contact-link").cursor_pointer()
                    .text_color(rgb(palette.accent)).child("psmux").on_click(|_, _, cx| cx.open_url(CONTACT_URL))))
                .child("License MIT OR Apache-2.0"))
            .into_any_element()
    }

    fn about_help(&self, _: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let primary = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        let shortcuts = [
            (format!("{primary}+N"), "New host"),
            (
                format!("{primary}+T"),
                "Jump to the QuickConnect address bar",
            ),
            (format!("{primary}+Shift+D"), "Disconnect session"),
            (
                if cfg!(target_os = "macos") {
                    "Cmd+Ctrl+F"
                } else {
                    "F11"
                }
                .to_owned(),
                "Toggle fullscreen",
            ),
            (
                "Ctrl+Tab / Ctrl+Shift+Tab".to_owned(),
                "Next / previous tab",
            ),
            (format!("{primary}+Shift+W"), "Close the current tab"),
            (format!("{primary}+Shift+L"), "Back to the library"),
            (format!("{primary}+Alt+D"), "Split the pane to the right"),
            (format!("{primary}+Alt+Shift+D"), "Split the pane downwards"),
            (format!("{primary}+Alt+[ / ]"), "Previous / next pane"),
            (
                format!("{primary}+Alt+Z"),
                "Maximise the current pane, or restore it",
            ),
            (format!("{primary}+Alt+="), "Give every pane an equal share"),
            (format!("{primary}+Alt+W"), "Close the current pane"),
            ("F9".to_owned(), "Connection metrics"),
            ("F12".to_owned(), "Release remote input"),
        ];
        div().id("help-content").overflow_y_scroll().max_h(px(375.)).flex().flex_col().gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Getting started"))
            .child("Use Scan network to find computers nearby, or New Host to add one by address.")
            .child("Double-click a tile to connect.")
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Keyboard shortcuts"))
            .children(shortcuts.into_iter().map(|(keys, what)| {
                div().flex().gap_2().child(div().w(px(155.)).flex_shrink_0().text_color(rgb(palette.secondary)).child(keys)).child(what)
            }))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Troubleshooting"))
            .child("Discovery uses mDNS and a subnet sweep. If a host is on another network, add it by IP with New Host.")
            .child("If keyboard input is not reaching the remote machine, check that remote input is enabled.")
            .into_any_element()
    }
}

fn dirty_label() -> &'static str {
    if env!("DESKVNC_GIT_DIRTY") == "dirty" {
        " (locally modified)"
    } else {
        ""
    }
}
