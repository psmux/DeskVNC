use super::onboarding::Palette;
use gpui::{
    deferred, div, prelude::*, px, rgb, rgba, AnyElement, Context, Div, FontWeight,
    PathPromptOptions, SharedString, Window,
};
use remote_core::ProtocolKind;

use crate::icons::icon;

use super::{
    catalog::Menu,
    catalog_view::{icon_button, menu_item, menu_panel, os_label},
    scrollbar::vertical_scrollbar,
    view::{button, error_line},
    Field, HostEditor, Library,
};

struct ProtocolChoice {
    id: &'static str,
    label: &'static str,
}

const PROTOCOLS: [ProtocolChoice; 5] = [
    ProtocolChoice {
        id: "vnc",
        label: "VNC",
    },
    ProtocolChoice {
        id: "rdp",
        label: "RDP",
    },
    ProtocolChoice {
        id: "ssh",
        label: "SSH",
    },
    ProtocolChoice {
        id: "gamestream",
        label: "GameStream",
    },
    ProtocolChoice {
        id: "boundary",
        label: "Boundary",
    },
];

impl Library {
    pub(super) fn browse_key_file(&self, field: Field, window: &Window, cx: &mut Context<Self>) {
        let host = self.editor.as_ref().map(|editor| editor.generation);
        let credential = self
            .credential_editor
            .as_ref()
            .map(|editor| editor.profile.id.clone());
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose an SSH private key".into()),
        });
        cx.spawn_in(window, async move |entity, async_cx| {
            let Ok(Ok(Some(paths))) = picker.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    let same_editor = match field {
                        Field::CredentialKey => view
                            .credential_editor
                            .as_ref()
                            .is_some_and(|editor| credential.as_ref() == Some(&editor.profile.id)),
                        _ => view
                            .editor
                            .as_ref()
                            .is_some_and(|editor| host == Some(editor.generation)),
                    };
                    if same_editor {
                        if let Some(value) = view.field_text_mut(field) {
                            *value = path.to_string_lossy().into_owned();
                            view.select(field, window, cx);
                        }
                    }
                })
            });
        })
        .detach();
    }

    pub(super) fn key_path_control(
        &self,
        id: &'static str,
        field: Field,
        value: &str,
        placeholder: &str,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(self.field(id, field, value, placeholder, cx)),
            )
            .child(
                button(self.palette, "browse-key-file", "Browse…", false).on_click(
                    cx.listener(move |this, _, window, cx| this.browse_key_file(field, window, cx)),
                ),
            )
    }

    pub(super) fn tab_editor(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &self.editor else { return };
        let kind = editor.profile.protocol_kind();
        let mut fields = vec![
            Field::Name,
            Field::EditorProtocol,
            Field::Address,
            Field::Port,
        ];
        if kind == Some(ProtocolKind::Vnc) {
            fields.push(Field::EditorScreenMode);
        }
        let linked = self.catalog.credentials.iter().any(|credential| {
            kind.is_some_and(|kind| credential.fits(kind))
                && Some(credential.id.as_str()) == editor.profile.credential_id.as_deref()
        });
        if matches!(
            kind,
            Some(ProtocolKind::Vnc | ProtocolKind::Rdp | ProtocolKind::Ssh)
        ) {
            fields.push(Field::EditorCredential);
            if !linked {
                if matches!(kind, Some(ProtocolKind::Rdp | ProtocolKind::Ssh))
                    || super::editor_login::vnc_takes_username(&editor.profile)
                {
                    fields.push(Field::EditorUsername);
                }
                if kind == Some(ProtocolKind::Rdp) {
                    fields.push(Field::EditorDomain);
                }
                let uses_agent = kind == Some(ProtocolKind::Ssh)
                    && editor.ssh.value.as_ref().is_ok_and(|settings| {
                        settings.options.auth == remote_core::SshAuthKind::Agent
                    });
                if !uses_agent {
                    fields.push(Field::EditorPassword);
                }
            }
        } else if kind == Some(ProtocolKind::Boundary) {
            fields.push(Field::EditorPassword);
        }
        fields.extend([Field::EditorGroup, Field::EditorOs, Field::EditorAdvanced]);
        if editor.advanced {
            if let Ok(tunnel) = &editor.tunnel.value {
                if tunnel.enabled && matches!(kind, Some(ProtocolKind::Vnc | ProtocolKind::Rdp)) {
                    fields.extend([Field::TunnelHost, Field::TunnelPort, Field::TunnelUser]);
                    if tunnel.auth == vnc_store::TunnelAuth::KeyFile {
                        fields.push(Field::TunnelKeyPath);
                    }
                    if tunnel.auth != vnc_store::TunnelAuth::Agent {
                        fields.push(Field::TunnelSecret);
                    }
                }
            }
            fields.push(Field::WakeMac);
            if kind == Some(ProtocolKind::Rdp) {
                if let Some(gateway) = editor
                    .rdp
                    .value
                    .as_ref()
                    .ok()
                    .and_then(|rdp| rdp.options.gateway.as_ref())
                {
                    fields.push(Field::GatewayHost);
                    if gateway.separate_credentials {
                        fields.extend([Field::GatewayUser, Field::GatewayPassword]);
                    }
                }
            }
            if kind == Some(ProtocolKind::Ssh) {
                if let Ok(settings) = &editor.ssh.value {
                    let ssh = &settings.options;
                    if ssh.auth == remote_core::SshAuthKind::KeyFile && !linked {
                        fields.push(Field::SshKeyPath);
                    }
                    if ssh.wsl {
                        fields.push(Field::SshDistro);
                    }
                    if ssh.multiplexer != remote_core::MultiplexerKind::None {
                        fields.push(Field::SshSessionName);
                    }
                    if ssh.multiplexer == remote_core::MultiplexerKind::Custom {
                        fields.push(Field::SshCustomCommand);
                    }
                    fields.push(Field::SshStartupCommand);
                }
            }
        }
        fields.extend([Field::EditorCancel, Field::EditorSave]);
        self.catalog.menu = None;
        self.tab_fields(&fields, backwards, window, cx);
    }

    pub(super) fn editor_control_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let activate = matches!(key, "enter" | "return" | "space" | " ");
        let back = matches!(key, "left" | "up");
        let step = back || matches!(key, "right" | "down");
        let Some(editor) = self.editor.as_mut() else {
            return false;
        };
        match self.field {
            Some(Field::EditorProtocol) if activate || step => {
                let index = PROTOCOLS
                    .iter()
                    .position(|choice| choice.id == editor.profile.protocol);
                select_protocol(
                    editor,
                    PROTOCOLS[next_editor_choice(index, PROTOCOLS.len(), back)].id,
                );
                self.error = None;
            }
            Some(Field::EditorScreenMode) if activate || step => {
                editor.profile.apple_high_performance = !editor.profile.apple_high_performance;
                self.catalog.menu = None;
            }
            Some(Field::EditorCredential) if activate || step => {
                let kind = editor.profile.protocol_kind();
                let values: Vec<_> = std::iter::once(None)
                    .chain(
                        self.catalog
                            .credentials
                            .iter()
                            .filter(|item| kind.is_some_and(|kind| item.fits(kind)))
                            .map(|item| Some(item.id.clone())),
                    )
                    .collect();
                let index = values
                    .iter()
                    .position(|id| id == &editor.profile.credential_id);
                self.set_editor_credential(
                    values[next_editor_choice(index, values.len(), back)].clone(),
                    cx,
                );
                return true;
            }
            Some(Field::EditorGroup) if activate || step => {
                let values: Vec<_> = std::iter::once(None)
                    .chain(
                        self.catalog
                            .groups
                            .iter()
                            .map(|group| Some(group.id.clone())),
                    )
                    .collect();
                let index = values.iter().position(|id| id == &editor.profile.group_id);
                self.set_editor_group(
                    values[next_editor_choice(index, values.len(), back)].clone(),
                    cx,
                );
                return true;
            }
            Some(Field::EditorOs) if activate || step => {
                let values = [None, Some("windows"), Some("macos"), Some("linux")];
                let index = values
                    .iter()
                    .position(|os| *os == editor.profile.os_hint.as_deref());
                editor.profile.os_hint =
                    values[next_editor_choice(index, values.len(), back)].map(str::to_owned);
            }
            Some(Field::EditorAdvanced) if activate => editor.advanced = !editor.advanced,
            Some(Field::EditorCancel) if activate => {
                self.dismiss_editor(cx);
                self.reset_tab_focus(window, cx);
                return true;
            }
            Some(Field::EditorSave) if activate => {
                let result = self.save_host(window, cx);
                self.set_result(result, cx);
                return true;
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn open_import(
        &mut self,
        mut import: vnc_store::RdpImport,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut notes = import.warnings;
        if !import.ignored.is_empty() {
            notes.push(format!("Settings skipped: {}", import.ignored.join(", ")));
        }
        if import.unparseable > 0 {
            notes.push(format!("{} lines could not be read.", import.unparseable));
        }
        if let Ok(Some(mut settings)) =
            vnc_store::RdpSettings::parse(import.profile.rdp_settings.as_deref())
        {
            if let Some(gateway) = settings.options.gateway.as_mut() {
                if gateway.access_token.take().is_some() {
                    notes.push("The gateway access token was skipped. Enter gateway credentials before connecting.".into());
                    match settings.to_json() {
                        Ok(json) => import.profile.rdp_settings = Some(json),
                        Err(error) => {
                            self.set_result(Err(error.into()), cx);
                            return;
                        }
                    }
                }
            }
        }
        self.open_editor(import.profile, false, window, cx);
        if let Some(editor) = &mut self.editor {
            editor.login.username = import.username.unwrap_or_default();
            editor.advanced = !notes.is_empty();
            editor.import_notes = notes;
        }
        cx.notify();
    }

    pub(super) fn edit_dialog(
        &self,
        editor: &HostEditor,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = self.palette;
        let viewport = window.viewport_size();
        let height: f32 = viewport.height.into();
        let width = px(720.).min(viewport.width - px(36.));
        let spacing = if height < 720. { 9. } else { 15. };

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
                    .w(width)
                    .max_w_full()
                    .max_h(px((height - 36.).max(200.)))
                    .flex()
                    .flex_col()
                    .bg(rgb(palette.surface))
                    .border_1()
                    .border_color(rgb(palette.outline))
                    .rounded(px(14.))
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(18.))
                            .h(px(48.))
                            .flex_shrink_0()
                            .border_b_1()
                            .border_color(rgb(palette.outline))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if editor.editing {
                                        "Edit Host"
                                    } else {
                                        "New Host"
                                    }),
                            )
                            .child(
                                icon_button(palette, "close-editor", "close", false).on_click(
                                    cx.listener(|this, _, _, cx| this.dismiss_editor(cx)),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .min_h_0()
                            .child(
                                div()
                                    .id("edit-scroll")
                                    .w_full()
                                    .min_h_0()
                                    .overflow_hidden()
                                    .overflow_y_scroll()
                                    .track_scroll(&editor.scroll)
                                    .p(px(18.))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(spacing))
                                            .when(!editor.import_notes.is_empty(), |body| {
                                                body.child(
                                                    div()
                                                        .rounded_md()
                                                        .border_1()
                                                        .border_color(rgb(palette.outline))
                                                        .bg(rgb(palette.inset))
                                                        .p_3()
                                                        .child("About this import")
                                                        .children(editor.import_notes.iter().map(
                                                            |note| {
                                                                div()
                                                                    .text_color(rgb(
                                                                        palette.secondary
                                                                    ))
                                                                    .child(note.clone())
                                                            },
                                                        )),
                                                )
                                            })
                                            .child(labeled(
                                                palette,
                                                "Name",
                                                self.field(
                                                    "name",
                                                    Field::Name,
                                                    &editor.profile.friendly_name,
                                                    "Office desktop",
                                                    cx,
                                                ),
                                            ))
                                            .child(labeled(
                                                palette,
                                                "Protocol",
                                                self.protocols(editor, cx),
                                            ))
                                            .child(
                                                div()
                                                    .flex()
                                                    .gap(px(12.))
                                                    .child(div().flex_1().min_w_0().child(labeled(
                                                        palette,
                                                        "Address",
                                                        self.field(
                                                            "address",
                                                            Field::Address,
                                                            &editor.profile.address,
                                                            "Hostname or IP address",
                                                            cx,
                                                        ),
                                                    )))
                                                    .child(div().w(px(112.)).child(labeled(
                                                        palette,
                                                        "Port",
                                                        self.field(
                                                            "port",
                                                            Field::Port,
                                                            &editor.port,
                                                            "5900",
                                                            cx,
                                                        ),
                                                    ))),
                                            )
                                            .when(
                                                editor.profile.protocol_kind()
                                                    == Some(ProtocolKind::Vnc),
                                                |body| body.child(self.screen_mode(editor, cx)),
                                            )
                                            .child(self.credential_fields(editor, cx))
                                            .child(
                                                div()
                                                    .flex()
                                                    .gap(px(12.))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .child(self.group_field(editor, cx)),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .child(self.os_field(editor, cx)),
                                                    ),
                                            )
                                            .children(
                                                (!self.catalog.tags.is_empty())
                                                    .then(|| self.editor_tags(editor, cx)),
                                            )
                                            .child(self.advanced_fields(editor, cx))
                                            .children(self.error.as_deref().map(error_line)),
                                    ),
                            )
                            .child(vertical_scrollbar(&editor.scroll, palette.secondary)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .items_center()
                            .gap_2()
                            .px(px(18.))
                            .pb(px(18.))
                            .pt(px(2.))
                            .flex_shrink_0()
                            .child(
                                button(palette, "cancel-edit", "Cancel", false)
                                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_editor(cx)))
                                    .when(self.field == Some(Field::EditorCancel), |button| {
                                        button.border_color(rgb(palette.accent))
                                    }),
                            )
                            .child(
                                button(
                                    palette,
                                    "save-host",
                                    if editor.editing {
                                        "Save Changes"
                                    } else {
                                        "Add Host"
                                    },
                                    true,
                                )
                                .when(self.field == Some(Field::EditorSave), |button| {
                                    button.border_color(rgb(palette.primary))
                                })
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        let result = this.save_host(window, cx);
                                        this.set_result(result, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn protocols(&self, editor: &HostEditor, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .child(
                div()
                    .grid()
                    .grid_cols(5)
                    .gap(px(2.))
                    .p(px(2.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(rgb(palette.outline))
                    .when(self.field == Some(Field::EditorProtocol), |control| {
                        control.border_color(rgb(palette.accent))
                    })
                    .children(PROTOCOLS.iter().map(|protocol| {
                        let chosen = editor.profile.protocol == protocol.id;
                        let id = protocol.id;
                        div()
                            .id(id)
                            .h(px(34.))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .px(px(4.))
                            .rounded_md()
                            .cursor_pointer()
                            .text_center()
                            .font_weight(FontWeight::MEDIUM)
                            .bg(rgb(if chosen {
                                palette.selected
                            } else {
                                palette.surface
                            }))
                            .text_color(rgb(if chosen {
                                palette.accent
                            } else {
                                palette.secondary
                            }))
                            .hover(|d| {
                                d.bg(rgb(if chosen {
                                    palette.selected
                                } else {
                                    palette.inset
                                }))
                            })
                            .child(protocol.label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(editor) = this.editor.as_mut() {
                                    select_protocol(editor, id);
                                }
                                this.error = None;
                                this.catalog.menu = None;
                                cx.notify();
                            }))
                    })),
            )
            .when(editor.profile.protocol == "gamestream", |picker| {
                picker.child(hint(
                    palette,
                    "GameStream connections are unavailable in this build.",
                ))
            })
            .into_any_element()
    }

    fn credential_fields(&self, editor: &HostEditor, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let kind = editor.profile.protocol_kind();
        let choices = self
            .catalog
            .credentials
            .iter()
            .filter(|credential| kind.is_some_and(|kind| credential.fits(kind)));
        let selected = choices.clone().find(|credential| {
            Some(credential.id.as_str()) == editor.profile.credential_id.as_deref()
        });
        let label = selected
            .map(|credential| credential.name.as_str())
            .unwrap_or("This host only");
        let account = selected.and_then(|credential| credential.username.as_deref());
        let domain = selected.and_then(|credential| credential.domain.as_deref());
        let has_secret = selected.map_or(editor.profile.has_password, |credential| {
            credential.has_secret
        });
        let picker = div()
            .relative()
            .child(
                selector(palette, "credential", label.to_owned())
                    .when(self.field == Some(Field::EditorCredential), |control| {
                        control.border_color(rgb(palette.accent))
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_menu(Menu::Credential, cx);
                    })),
            )
            .children((self.catalog.menu == Some(Menu::Credential)).then(|| {
                deferred(
                    menu_panel(palette)
                        .top(px(32.))
                        .w_full()
                        .child(
                            menu_item(palette, "host-credential", "This host only").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.set_editor_credential(None, cx);
                                }),
                            ),
                        )
                        .children(choices.map(|credential| {
                            let id = credential.id.clone();
                            div()
                                .id(SharedString::from(id.clone()))
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .hover(|d| d.bg(rgb(palette.selected)))
                                .cursor_pointer()
                                .child(credential.name.clone())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_editor_credential(Some(id.clone()), cx)
                                }))
                        }))
                        .child(
                            menu_item(palette, "new-credential", "New saved credential…").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.open_credential_editor(None, true, window, cx)
                                }),
                            ),
                        ),
                )
                .with_priority(2)
            }));
        if kind == Some(ProtocolKind::Boundary) {
            let password = "*".repeat(editor.login.password.chars().count());
            return labeled(
                palette,
                "Unattended access password",
                self.field(
                    "boundary-password",
                    Field::EditorPassword,
                    &password,
                    if has_secret {
                        "(unchanged)"
                    } else {
                        "Optional for paired computers"
                    },
                    cx,
                ),
            )
            .into_any_element();
        }
        if kind.is_none() {
            return div().into_any_element();
        }
        let identity = kind == Some(ProtocolKind::Rdp)
            || kind == Some(ProtocolKind::Ssh)
            || super::editor_login::vnc_takes_username(&editor.profile);
        let password = "*".repeat(editor.login.password.chars().count());
        let ssh_auth = editor
            .ssh
            .value
            .as_ref()
            .map(|settings| settings.options.auth)
            .unwrap_or_default();
        let is_ssh = kind == Some(ProtocolKind::Ssh);
        let password_label = if is_ssh && ssh_auth == remote_core::SshAuthKind::KeyFile {
            "Key passphrase"
        } else {
            "Password"
        };
        let placeholder = if has_secret {
            "(unchanged)"
        } else {
            "Optional"
        };
        let credential = labeled(palette, "Credential", picker);
        let username = identity.then(|| {
            labeled(
                palette,
                "User name",
                if selected.is_some() {
                    credential_value(palette, account.unwrap_or("Asked by the server"))
                        .into_any_element()
                } else {
                    self.field(
                        "host-user",
                        Field::EditorUsername,
                        &editor.login.username,
                        if kind == Some(ProtocolKind::Rdp) {
                            "Administrator"
                        } else {
                            placeholder
                        },
                        cx,
                    )
                    .into_any_element()
                },
            )
        });
        let secret = (!is_ssh || ssh_auth != remote_core::SshAuthKind::Agent || selected.is_some())
            .then(|| {
                labeled(
                    palette,
                    password_label,
                    if selected.is_some() {
                        credential_value(
                            palette,
                            if has_secret {
                                "Saved"
                            } else {
                                "Ask when connecting"
                            },
                        )
                        .into_any_element()
                    } else {
                        self.field(
                            "host-password",
                            Field::EditorPassword,
                            &password,
                            placeholder,
                            cx,
                        )
                        .into_any_element()
                    },
                )
            });
        let row = || div().grid().grid_cols(2).gap(px(12.));
        if kind == Some(ProtocolKind::Rdp) {
            let domain = labeled(
                palette,
                "Domain",
                if selected.is_some() {
                    credential_value(palette, domain.unwrap_or("Optional")).into_any_element()
                } else {
                    self.field(
                        "host-domain",
                        Field::EditorDomain,
                        &editor.login.domain,
                        "Optional",
                        cx,
                    )
                    .into_any_element()
                },
            );
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(credential)
                .child(row().children(username).child(domain))
                .children(secret)
                .into_any_element()
        } else if let Some(username) = username {
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(credential)
                .child(row().child(username).children(secret))
                .into_any_element()
        } else {
            row().child(credential).children(secret).into_any_element()
        }
    }

    fn editor_tags(&self, editor: &HostEditor, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        labeled(
            palette,
            "Tags",
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(self.catalog.tags.iter().map(|tag| {
                    let id = tag.id.clone();
                    let selected = editor.profile.tags.contains(&id);
                    div()
                        .id(SharedString::from(id.clone()))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if selected {
                            palette.accent
                        } else {
                            palette.outline
                        }))
                        .bg(rgb(if selected {
                            palette.selected
                        } else {
                            palette.surface
                        }))
                        .px_2()
                        .py_1()
                        .cursor_pointer()
                        .child(tag.name.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(editor) = &mut this.editor {
                                if editor.profile.tags.contains(&id) {
                                    editor.profile.tags.retain(|tag| tag != &id);
                                } else {
                                    editor.profile.tags.push(id.clone());
                                }
                                cx.notify();
                            }
                        }))
                })),
        )
        .into_any_element()
    }

    fn set_editor_credential(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            if editor.profile.credential_id != id {
                editor.login.password = zeroize::Zeroizing::default();
            }
            editor.profile.credential_id = id;
        }
        self.catalog.menu = None;
        cx.notify();
    }

    fn group_field(&self, editor: &HostEditor, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let value = self
            .catalog
            .groups
            .iter()
            .find(|group| Some(group.id.as_str()) == editor.profile.group_id.as_deref())
            .map_or("No group", |group| group.name.as_str());
        labeled(
            palette,
            "Group",
            div()
                .relative()
                .child(
                    selector(palette, "group", value.to_owned())
                        .when(self.field == Some(Field::EditorGroup), |control| {
                            control.border_color(rgb(palette.accent))
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_menu(Menu::Group, cx);
                        })),
                )
                .children((self.catalog.menu == Some(Menu::Group)).then(|| {
                    deferred(
                        menu_panel(palette)
                            .bottom(px(32.))
                            .w_full()
                            .child(menu_item(palette, "no-group", "No group").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.set_editor_group(None, cx);
                                }),
                            ))
                            .children(self.catalog.groups.iter().map(|group| {
                                let group_id = group.id.clone();
                                div()
                                    .id(SharedString::from(group_id.clone()))
                                    .px_2()
                                    .py_1()
                                    .rounded_sm()
                                    .hover(|d| d.bg(rgb(palette.selected)))
                                    .cursor_pointer()
                                    .child(group.name.clone())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_editor_group(Some(group_id.clone()), cx)
                                    }))
                            })),
                    )
                    .with_priority(2)
                })),
        )
        .into_any_element()
    }

    fn set_editor_group(&mut self, group: Option<String>, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            editor.profile.group_id = group;
        }
        self.catalog.menu = None;
        cx.notify();
    }

    fn os_field(&self, editor: &HostEditor, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        labeled(
            palette,
            "Operating system",
            div()
                .relative()
                .child(
                    selector(palette, "os", os_label(editor.profile.os_hint.as_deref()))
                        .when(self.field == Some(Field::EditorOs), |control| {
                            control.border_color(rgb(palette.accent))
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Os, cx))),
                )
                .children((self.catalog.menu == Some(Menu::Os)).then(|| {
                    deferred(
                        menu_panel(palette).bottom(px(32.)).w_full().children(
                            [
                                ("unknown", None),
                                ("windows", Some("windows")),
                                ("macos", Some("macos")),
                                ("linux", Some("linux")),
                            ]
                            .map(|(id, os)| {
                                menu_item(palette, id, os_label(os)).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let Some(editor) = &mut this.editor {
                                            editor.profile.os_hint = os.map(str::to_owned);
                                        }
                                        this.catalog.menu = None;
                                        cx.notify();
                                    },
                                ))
                            }),
                        ),
                    )
                    .with_priority(2)
                })),
        )
        .into_any_element()
    }

    fn advanced_fields(&self, editor: &HostEditor, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        div()
            .rounded_md()
            .border_1()
            .border_color(rgb(if self.field == Some(Field::EditorAdvanced) {
                palette.accent
            } else {
                palette.outline
            }))
            .child(
                div()
                    .id("advanced")
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h(px(36.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(palette.inset)))
                    .child(icon("chevron", 13., palette.secondary))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Advanced"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(editor) = &mut this.editor {
                            editor.advanced = !editor.advanced;
                        }
                        this.catalog.menu = None;
                        cx.notify();
                    })),
            )
            .when(editor.advanced, |section| {
                section.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_3()
                        .pb_3()
                        .text_color(rgb(palette.secondary))
                        .when(
                            matches!(
                                editor.profile.protocol_kind(),
                                Some(ProtocolKind::Vnc | ProtocolKind::Rdp)
                            ),
                            |fields| {
                                fields
                                    .child(self.graphical_options(
                                        editor,
                                        editor.profile.protocol_kind() == Some(ProtocolKind::Rdp),
                                        cx,
                                    ))
                                    .child(self.tunnel_editor(editor, cx))
                            },
                        )
                        .child(labeled(
                            palette,
                            "MAC address (for Wake-on-LAN)",
                            self.field(
                                "wol-mac",
                                Field::WakeMac,
                                editor.profile.wol_mac.as_deref().unwrap_or_default(),
                                "aa:bb:cc:dd:ee:ff",
                                cx,
                            ),
                        ))
                        .when(
                            editor.profile.protocol_kind() == Some(ProtocolKind::Rdp),
                            |panel| panel.child(self.rdp_options_editor(editor, cx)),
                        )
                        .when(
                            editor.profile.protocol_kind() == Some(ProtocolKind::Ssh),
                            |panel| panel.child(self.ssh_options_editor(editor, cx)),
                        ),
                )
            })
            .into_any_element()
    }
}

fn next_editor_choice(index: Option<usize>, len: usize, backwards: bool) -> usize {
    match index {
        Some(index) if backwards => (index + len - 1) % len,
        Some(index) => (index + 1) % len,
        None if backwards => len - 1,
        None => 0,
    }
}

pub(super) fn labeled(palette: Palette, label: &'static str, field: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_color(rgb(palette.secondary))
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        )
        .child(field)
}

pub(super) fn hint(palette: Palette, text: &'static str) -> Div {
    div()
        .text_color(rgb(palette.secondary))
        .text_size(px(11.))
        .child(text)
}

fn credential_value(palette: Palette, text: &str) -> Div {
    div()
        .w_full()
        .h(px(30.))
        .flex()
        .items_center()
        .overflow_hidden()
        .px_3()
        .rounded_md()
        .border_1()
        .border_color(rgb(palette.outline))
        .bg(rgb(palette.inset))
        .text_color(rgb(palette.secondary))
        .child(text.to_owned())
}

pub(super) fn selector(
    palette: Palette,
    id: &'static str,
    text: impl Into<SharedString>,
) -> gpui::Stateful<Div> {
    button(palette, id, text, false)
        .w_full()
        .justify_between()
        .child(icon("chevron", 13., palette.secondary))
}

fn select_protocol(editor: &mut HostEditor, id: &str) {
    let old_default = default_port(&editor.profile.protocol);
    if !editor.port_touched
        && (editor.port.is_empty() || editor.port.parse::<u16>().ok() == Some(old_default))
    {
        editor.port = default_port(id).to_string();
    }
    if editor.profile.protocol != id {
        editor.login = super::editor_login::EditorLogin::default();
        editor.profile.credential_id = None;
    }
    editor.profile.protocol = id.to_owned();
    if id == "rdp" && editor.profile.os_hint.is_none() {
        editor.profile.os_hint = Some("windows".into());
    }
}

fn default_port(id: &str) -> u16 {
    ProtocolKind::parse(id).map_or(47989, ProtocolKind::default_port)
}
