use gpui::{deferred, div, prelude::*, px, AnyElement, Context};

use super::{
    catalog::Menu,
    catalog_view::{menu_item, menu_panel},
    controls::checkbox,
    editor_view::{hint, labeled, selector},
    HostEditor, Library,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HostOption {
    ScreenMode,
    Security,
    MacSession,
    Quality,
    Scaling,
    Keyboard,
}

impl HostOption {
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::ScreenMode => ("screen-mode", "Screen mode"),
            Self::Security => ("security", "Security type"),
            Self::MacSession => ("mac-session", "When someone is using the Mac"),
            Self::Quality => ("quality", "Quality"),
            Self::Scaling => ("scaling", "Scaling"),
            Self::Keyboard => ("keyboard", "Keyboard mode"),
        }
    }

    fn options(self, rdp: bool) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::ScreenMode => &[
                ("auto", "Auto (prefer High Performance)"),
                ("standard", "Standard"),
            ],
            Self::Security => &[
                ("auto", "Auto"),
                ("vencrypt-x509", "VeNCrypt (TLS + X.509)"),
                ("ra2", "RSA-AES (RA2)"),
                ("apple-srp-rsa", "Apple Screen Sharing (encrypted)"),
                ("apple-srp", "Apple Screen Sharing (SRP)"),
                ("apple-dh", "Apple Screen Sharing (Diffie-Hellman)"),
                ("vncauth", "VNC password only"),
                ("none", "None"),
            ],
            Self::MacSession => &[
                ("ask", "Ask me"),
                ("share", "Ask to share their screen"),
                ("separate", "Start a separate session"),
            ],
            Self::Quality if rdp => &[
                ("auto", "Auto"),
                ("high", "High"),
                ("medium", "Medium"),
                ("low", "Low"),
            ],
            Self::Quality => &[
                ("auto", "Auto"),
                ("high", "High"),
                ("medium", "Medium"),
                ("low", "Low"),
                ("bw", "Black & White"),
            ],
            Self::Scaling => &[
                ("aspect-fit", "Aspect fit"),
                ("fit", "Fit to window"),
                ("actual", "Actual size (1:1)"),
                ("remote-resize", "Remote resize"),
            ],
            Self::Keyboard if rdp => &[
                ("auto", "Auto"),
                ("unicode", "Unicode"),
                ("scancode", "Scancode"),
            ],
            Self::Keyboard => &[
                ("auto", "Auto"),
                ("keysym", "Keysym"),
                ("unicode", "Unicode"),
                ("scancode", "Scancode"),
            ],
        }
    }

    fn get(self, editor: &HostEditor) -> &str {
        let host = &editor.profile;
        match self {
            Self::ScreenMode => {
                if host.apple_high_performance {
                    "auto"
                } else {
                    "standard"
                }
            }
            Self::Security => host.security_pref.as_deref().unwrap_or("auto"),
            Self::MacSession => {
                remote_core::MacSessionChoice::parse(host.mac_session.as_deref()).as_str()
            }
            Self::Quality => &host.quality_pref,
            Self::Scaling => &host.scaling_mode,
            Self::Keyboard => &host.keyboard_mode,
        }
    }

    fn apply(self, editor: &mut HostEditor, value: &str) {
        let host = &mut editor.profile;
        match self {
            Self::ScreenMode => host.apple_high_performance = value == "auto",
            Self::Security => host.security_pref = (value != "auto").then(|| value.to_owned()),
            Self::MacSession => host.mac_session = Some(value.to_owned()),
            Self::Quality => host.quality_pref = value.to_owned(),
            Self::Scaling => host.scaling_mode = value.to_owned(),
            Self::Keyboard => host.keyboard_mode = value.to_owned(),
        }
    }
}

impl Library {
    pub(super) fn graphical_options(
        &self,
        editor: &HostEditor,
        rdp: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .when(!rdp, |fields| {
                fields.child(
                    div()
                        .grid()
                        .grid_cols(2)
                        .gap_3()
                        .child(self.graphical_choice(editor, HostOption::Security, false, cx))
                        .child(self.graphical_choice(editor, HostOption::MacSession, false, cx)),
                )
            })
            .child(
                div()
                    .grid()
                    .grid_cols(2)
                    .gap_3()
                    .child(self.graphical_choice(editor, HostOption::Quality, rdp, cx))
                    .child(self.graphical_choice(editor, HostOption::Scaling, rdp, cx))
                    .child(self.graphical_choice(editor, HostOption::Keyboard, rdp, cx)),
            )
            .child(
                checkbox(
                    palette,
                    "lock-view-only",
                    "View only",
                    editor.profile.view_only,
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(editor) = &mut this.editor {
                        editor.profile.view_only = !editor.profile.view_only;
                        cx.notify();
                    }
                })),
            )
            .into_any_element()
    }

    pub(super) fn screen_mode(&self, editor: &HostEditor, cx: &Context<Self>) -> gpui::Div {
        self.graphical_choice(editor, HostOption::ScreenMode, false, cx)
            .when(editor.profile.apple_high_performance, |field| {
                field.child(hint(
                    self.palette,
                    "High Performance uses a virtual display and may blank the Mac’s screen.",
                ))
            })
    }

    fn graphical_choice(
        &self,
        editor: &HostEditor,
        option: HostOption,
        rdp: bool,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let palette = self.palette;
        let (id, label) = option.label();
        let current = option.get(editor);
        let options = option.options(rdp);
        let caption = options
            .iter()
            .find(|(value, _)| *value == current)
            .map_or(current, |(_, label)| *label);
        let control = Menu::HostOption(option);
        labeled(
            palette,
            label,
            div()
                .relative()
                .child(
                    selector(palette, id, caption.to_owned())
                        .when(
                            option == HostOption::ScreenMode
                                && self.field == Some(super::Field::EditorScreenMode),
                            |control| control.border_color(gpui::rgb(palette.accent)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_menu(control, cx))),
                )
                .children((self.catalog.menu == Some(control)).then(|| {
                    deferred(menu_panel(palette).bottom(px(32.)).w_full().children(
                        options.iter().map(|&(value, label)| {
                            menu_item(palette, value, label).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Some(editor) = &mut this.editor {
                                        option.apply(editor, value);
                                    }
                                    this.catalog.menu = None;
                                    cx.notify();
                                },
                            ))
                        }),
                    ))
                    .with_priority(2)
                })),
        )
    }
}
