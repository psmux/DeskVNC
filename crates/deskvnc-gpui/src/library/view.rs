use super::onboarding::Palette;
use gpui::{
    div, prelude::*, px, rgb, rgba, AnyElement, Context, Div, MouseButton, SharedString, Window,
};
use remote_core::credentials::{CredentialKind, CredentialRequest};
use remote_core::MacSessionEvent;

use crate::viewer::Viewer;

use crate::icons::icon;

use super::{controls::checkbox, overlays::dialog, Field, Library};

impl Library {
    pub(super) fn field(
        &self,
        id: &'static str,
        field: Field,
        value: &str,
        placeholder: &str,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let active = self.field == Some(field);
        let content = if active && !self.select_all && (!value.is_empty() || placeholder.is_empty())
        {
            let at = self.cursor.map_or(value.len(), |position| {
                super::input::byte_index(value, position)
            });
            div()
                .flex()
                .items_center()
                .child(value[..at].to_owned())
                .child(
                    div()
                        .w(px(1.))
                        .h(px(14.))
                        .flex_shrink_0()
                        .bg(rgb(palette.accent)),
                )
                .child(value[at..].to_owned())
        } else {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(active && self.select_all && !value.is_empty(), |d| {
                    d.bg(rgb(palette.selected))
                })
                .child(if value.is_empty() { placeholder } else { value }.to_owned())
        };

        div()
            .id(id)
            .w_full()
            .h(px(30.))
            .px_3()
            .flex()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .rounded_md()
            .border_1()
            .border_color(rgb(if active {
                palette.accent
            } else {
                palette.outline
            }))
            .bg(rgb(palette.inset))
            .text_color(rgb(if value.is_empty() {
                palette.secondary
            } else {
                palette.primary
            }))
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.select(field, window, cx);
                }),
            )
            .gap(px(8.))
            .children(match field {
                Field::Search | Field::PaneQuery => Some(icon("search", 14., palette.secondary)),
                Field::QuickConnect => Some(icon("monitor", 14., palette.secondary)),
                _ => None,
            })
            .child(content)
    }

    fn credentials_dialog(&self, request: &CredentialRequest, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let Some(slot) = self.active_session() else {
            return div().into_any_element();
        };
        let form = &slot.credentials;
        let masked = "•".repeat(form.password.chars().count());
        let enabled = !form.password.is_empty();
        let prompt = match (slot.viewer.kind(), request.kind) {
            (remote_core::ProtocolKind::Rdp, CredentialKind::UsernameAndPassword) => {
                "needs your Windows sign-in before it will let you in."
            }
            (_, CredentialKind::UsernameAndPassword) => {
                "needs a user name and password before it will let you in."
            }
            _ => "needs a password before it will let you in.",
        };
        let content = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(credential_intro(
                palette,
                format!("{} {prompt}", slot.viewer.name),
                Some(request.method.clone()),
            ))
            .when(request.attempt > 1 || request.error.is_some(), |form| {
                form.child(credential_notice(
                    palette,
                    request.error.as_deref().filter(|message| !message.trim().is_empty())
                        .unwrap_or("Incorrect password. Try again."),
                    Some(format!("Attempt {}", request.attempt)),
                    true,
                ))
            })
            .when(request.kind == CredentialKind::UsernameAndPassword, |dialog| {
                dialog.child(labeled(
                    palette,
                    "User name",
                    self.field("username", Field::Username, &form.username, "", cx),
                ))
            })
            .when(
                request.kind == CredentialKind::UsernameAndPassword
                    && slot.viewer.kind() == remote_core::ProtocolKind::Rdp,
                |dialog| dialog.child(labeled(
                    palette,
                    "Domain",
                    self.field("login-domain", Field::LoginDomain, &form.domain, "", cx),
                ).child(div().text_color(rgb(palette.secondary)).child("Leave blank for a local account or an email-style user name."))),
            )
            .child(labeled(
                palette,
                "Password",
                self.field("password", Field::Password, &masked, "", cx),
            ))
            .when(request.truncates_password, |form| {
                form.child(credential_notice(
                    palette,
                    "This server uses legacy VNC authentication. Only the first 8 password bytes are used.",
                    None,
                    false,
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        checkbox(
                            palette,
                            "remember-login",
                            "Remember for this computer",
                            form.remember,
                            self.field == Some(Field::RememberLogin),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.select(Field::RememberLogin, window, cx);
                            this.toggle_remember_login(cx);
                        })),
                    )
                    .child(
                        div()
                            .pl(px(22.))
                            .text_color(rgb(palette.secondary))
                            .child("Saved only if this password works."),
                    ),
            )
            .children(slot.error.as_deref().map(|message| {
                credential_notice(palette, message, None, true)
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .pt_1()
                    .child(
                        button(palette, "cancel-login", "Cancel", false)
                            .when(self.field == Some(Field::CancelLogin), |control| {
                                control.border_color(rgb(palette.accent))
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_sign_in(cx))),
                    )
                    .child(
                        button(palette, "login", "Connect", true)
                            .when(self.field == Some(Field::SubmitLogin), |control| {
                                control.border_color(rgb(palette.primary))
                            })
                            .when(enabled, |control| {
                                control.on_click(cx.listener(|this, _, _, cx| {
                                    this.submit_credentials(cx);
                                }))
                            })
                            .when(!enabled, |control| control.opacity(0.45).cursor_default()),
                    ),
            );
        dialog(
            palette,
            "Authentication required",
            460.,
            content,
            cx.listener(|this, _, _, cx| this.cancel_sign_in(cx)),
        )
    }

    fn mac_session_dialog(
        &self,
        event: &MacSessionEvent,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let palette = self.palette;
        let (title, message, cancel, actions) = match event {
            MacSessionEvent::Choose {
                console_user,
                can_share,
                can_separate,
            } => {
                let person = if console_user.trim().is_empty() {
                    "Someone"
                } else {
                    console_user
                };
                let title = format!("{person} is at the Mac");
                let mut actions = Vec::new();
                if *can_separate {
                    actions.push(("mac-separate", "Log in separately", false, !can_share));
                }
                if *can_share {
                    actions.push(("mac-share", "Ask to share screen", true, true));
                }
                (
                    title,
                    "Choose how to connect to this Mac.",
                    "Cancel",
                    actions,
                )
            }
            MacSessionEvent::Waiting { console_user } => {
                let person = if console_user.trim().is_empty() {
                    "the person at the Mac"
                } else {
                    console_user
                };
                (
                    format!("Waiting for {person} to accept"),
                    "DeskVNC waits up to three minutes for an answer.",
                    "Cancel request",
                    Vec::new(),
                )
            }
            _ => return None,
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x000000a0))
                .occlude()
                .child(
                    div()
                        .w(px(530.))
                        .p_5()
                        .rounded_xl()
                        .bg(rgb(palette.surface))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(div().text_lg().child(title))
                        .child(div().text_color(rgb(palette.secondary)).child(message))
                        .children(
                            self.active_session()
                                .and_then(|slot| slot.error.as_deref())
                                .map(error_line),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    button(palette, "mac-session-cancel", cancel, false).on_click(
                                        cx.listener(|this, _, window, cx| {
                                            this.close_viewer(window, cx)
                                        }),
                                    ),
                                )
                                .children(actions.into_iter().map(
                                    |(id, label, share, primary)| {
                                        button(palette, id, label, primary).on_click(cx.listener(
                                            move |this, _, _, cx| {
                                                let result =
                                                    this.viewer_mut().map_or(Ok(()), |viewer| {
                                                        viewer.choose_mac_session(share)
                                                    });
                                                this.set_result(result, cx);
                                            },
                                        ))
                                    },
                                )),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn session_view(&self, viewer: &Viewer, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let credential_request = viewer.credential_prompt.pending();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .id("session-work-area")
                    .on_drag_move(cx.listener(Self::move_session_toolbar))
                    .child(self.render_frame_surface(viewer, true, cx))
                    .children(self.toolbar_menu_backdrop(cx))
                    .children(self.session_toolbar(viewer, cx))
                    .children(self.session_status(viewer, true, cx)),
            )
            .children(
                viewer
                    .presentation
                    .mac_session
                    .as_ref()
                    .and_then(|event| self.mac_session_dialog(event, cx)),
            )
            .children(
                self.active_session()
                    .filter(|_| credential_request.is_none() && viewer.presentation.trust.is_none())
                    .and_then(|slot| slot.error.as_deref())
                    .map(error_line),
            )
            .children(credential_request.map(|request| self.credentials_dialog(request, cx)))
            .when_some(viewer.presentation.trust.clone(), |root, prompt| {
                let remembered = prompt.clone();
                root.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgba(0x000000a0))
                        .occlude()
                        .child(
                            div()
                                .w(px(540.))
                                .p_5()
                                .rounded_xl()
                                .bg(rgb(palette.surface))
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(div().text_lg().child(
                                    if prompt.scheme == remote_core::pins::PinScheme::RdgTls {
                                        "Verify the RD Gateway"
                                    } else {
                                        "Verify the server fingerprint"
                                    },
                                ))
                                .children(
                                    (!prompt.subject.is_empty())
                                        .then(|| div().child(prompt.subject.clone())),
                                )
                                .child("SHA-256 of the server's public key")
                                .child(
                                    div()
                                        .text_color(rgb(palette.secondary))
                                        .child(prompt.fingerprint.clone()),
                                )
                                .children(prompt.digests.as_ref().map(|(thumbprint, sha256)| {
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(format!("Thumbprint: {thumbprint}"))
                                        .child(format!("Certificate SHA-256: {sha256}"))
                                }))
                                .children(
                                    self.active_session()
                                        .and_then(|slot| slot.error.as_deref())
                                        .map(error_line),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap_2()
                                        .child(
                                            button(palette, "reject", "Disconnect", false)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.close_viewer(window, cx)
                                                })),
                                        )
                                        .child(
                                            button(palette, "trust", "Connect once", false)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let result = this.trust_viewer(&prompt, false);
                                                    this.set_result(result, cx);
                                                })),
                                        )
                                        .child(
                                            button(
                                                palette,
                                                "trust-remember",
                                                "Trust this computer",
                                                true,
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    let result =
                                                        this.trust_viewer(&remembered, true);
                                                    this.set_result(result, cx);
                                                }),
                                            ),
                                        ),
                                ),
                        ),
                )
            })
            .into_any_element()
    }
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.demo {
            self.palette = Palette::for_theme(cx.global::<super::Theme>().dark(window));
        }
        let palette = self.palette;
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window);
        }
        let root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.canvas))
            .text_color(rgb(palette.primary))
            .text_size(px(12.));
        #[cfg(target_os = "macos")]
        let root = root.on_action(cx.listener(Self::on_native_menu));
        #[cfg(not(target_os = "macos"))]
        let root = root.child(self.app_menu_bar(cx));
        root.children(
            (self.session_windows.library.is_none() && !self.tabs.is_empty())
                .then(|| self.render_tabs(cx)),
        )
        .track_focus(&self.focus)
        .on_key_down(cx.listener(Self::on_key))
        .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, window, cx| {
            this.route_session_key(&event.keystroke, false, window, cx);
        }))
        .on_modifiers_changed(cx.listener(
            |this, event: &gpui::ModifiersChangedEvent, window, cx| {
                this.send_session_modifiers(event.modifiers, window, cx);
            },
        ))
        .child(div().relative().flex_1().min_h_0().child(
            match (self.tabs.active(), &self.onboarding) {
                (Some(_), _) => self.render_workspace(cx),
                (None, Some(onboarding)) => self.onboarding_view(onboarding, window, cx),
                (None, None) => self.host_library(window, cx),
            },
        ))
        .children(self.tab_context_menu(window, cx))
        .children(self.selection_context(window, cx))
        .children(
            self.editor
                .as_ref()
                .map(|editor| self.edit_dialog(editor, window, cx)),
        )
        .children(self.command_palette_view(window, cx))
        .children(self.name_prompt(cx))
        .children(self.scan_range_dialog(cx))
        .children(self.preferences_dialog(window, cx))
        .children(self.about.open.then(|| self.about_dialog(cx)))
        .children(self.credential_dialog(cx))
        .children(self.ssh_trust_dialog(cx))
        .children(self.help_dialog(cx))
        .children(self.disconnect_dialog(cx))
        .children(self.files_dialog(cx))
        .children(self.clipboard_dialog(cx))
        .children(self.connection_info_dialog(cx))
        .children(self.support_dialog(cx))
        .children(self.unlock_dialog(cx))
        .children(self.notifications(cx))
    }
}

pub(super) fn labeled(palette: Palette, label: &'static str, field: impl IntoElement) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_color(rgb(palette.secondary)).child(label))
        .child(field)
}

pub(super) fn credential_intro(
    palette: Palette,
    message: impl Into<SharedString>,
    detail: Option<String>,
) -> Div {
    div()
        .flex()
        .items_start()
        .gap_3()
        .child(div().pt(px(2.)).child(icon("lock", 20., palette.accent)))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(px(13.)).child(message.into()))
                .children(detail.map(|line| div().text_color(rgb(palette.secondary)).child(line))),
        )
}

pub(super) fn credential_notice(
    palette: Palette,
    message: &str,
    detail: Option<String>,
    danger: bool,
) -> Div {
    let accent = if danger {
        palette.danger
    } else {
        palette.warning
    };
    div()
        .flex()
        .items_start()
        .gap_2()
        .p_2()
        .rounded_md()
        .bg(rgba((accent << 8) | 0x24))
        .child(icon("alert", 15., accent))
        .child(div().min_w_0().flex_1().child(message.to_owned()).children(
            detail.map(|line| div().pt_1().text_color(rgb(palette.secondary)).child(line)),
        ))
}

pub(super) fn error_line(error: &str) -> Div {
    div()
        .px_3()
        .py_2()
        .text_color(rgb(0xffa4a4))
        .child(error.to_owned())
}

pub(super) fn button(
    palette: Palette,
    id: &'static str,
    label: impl Into<SharedString>,
    primary: bool,
) -> gpui::Stateful<Div> {
    button_shell(palette, id, primary).child(label.into())
}

pub(super) fn button_shell(
    palette: Palette,
    id: &'static str,
    primary: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .h(px(30.))
        .gap(px(7.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .border_1()
        .border_color(rgb(if primary {
            palette.accent
        } else {
            palette.outline
        }))
        .bg(rgb(if primary {
            palette.accent
        } else {
            palette.inset
        }))
        .text_color(rgb(if primary {
            palette.accent_fg
        } else {
            palette.primary
        }))
        .hover(|style| {
            style.bg(rgb(if primary {
                palette.accent
            } else {
                palette.inset
            }))
        })
        .cursor_pointer()
}
