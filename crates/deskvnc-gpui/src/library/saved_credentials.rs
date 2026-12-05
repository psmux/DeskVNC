use gpui::{div, prelude::*, rgb, AnyElement, Context, PromptLevel, Window};
use vnc_store::{CredentialKind, CredentialProfile, Error};
use zeroize::Zeroizing;

use super::{
    editor_view::labeled,
    overlays::{dialog, NoticeKind},
    view::{button, error_line},
    Field, Library,
};

pub(super) struct CredentialEditor {
    pub profile: CredentialProfile,
    pub secret: Zeroizing<String>,
    editing: bool,
    link_to_host: bool,
    busy: bool,
    error: Option<String>,
}

impl Library {
    pub(super) fn open_credential_editor(
        &mut self,
        profile: Option<CredentialProfile>,
        link_to_host: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editing = profile.is_some();
        let mut profile = profile.unwrap_or_default();
        if !editing
            && link_to_host
            && self
                .editor
                .as_ref()
                .and_then(|editor| editor.ssh.value.as_ref().ok())
                .is_some_and(|settings| settings.options.auth == remote_core::SshAuthKind::KeyFile)
        {
            profile.kind = CredentialKind::SshKey.as_str().into();
        }
        self.catalog.menu = None;
        self.credential_editor = Some(CredentialEditor {
            profile,
            secret: Zeroizing::default(),
            editing,
            link_to_host,
            busy: false,
            error: None,
        });
        self.select(Field::CredentialName, window, cx);
    }

    pub(super) fn close_credential_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .credential_editor
            .as_ref()
            .is_some_and(|form| form.busy)
        {
            return;
        }
        self.credential_editor = None;
        if self.editor.is_some() {
            self.select(Field::Name, window, cx);
        } else {
            self.reset_tab_focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn credential_editor_busy(&self) -> bool {
        self.credential_editor
            .as_ref()
            .is_some_and(|form| form.busy)
    }

    pub(super) fn save_credential_editor(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.credential_editor else {
            return;
        };
        if form.busy || form.profile.name.trim().is_empty() {
            return;
        }
        if form.profile.credential_kind() == Some(CredentialKind::SshKey)
            && form
                .profile
                .key_path
                .as_ref()
                .is_none_or(|value| value.trim().is_empty())
        {
            form.error = Some("Choose a key file.".into());
            cx.notify();
            return;
        }
        form.busy = true;
        form.error = None;
        let link = form.link_to_host;
        let mut row = form.profile.clone();
        row.name = row.name.trim().to_owned();
        row.updated_at = super::SystemTime::now()
            .duration_since(super::UNIX_EPOCH)
            .map_or(0, |time| time.as_secs() as i64);
        let id = row.id.clone();
        let secret = std::mem::take(&mut form.secret);
        let store = self.store.clone();
        let credentials = self.credential_store.clone();
        cx.spawn_in(window, async move |entity, async_cx| {
            let result = async_cx
                .background_executor()
                .spawn(async move {
                    let result = vnc_store::save_credential_profile(
                        &store,
                        &credentials,
                        &row,
                        Some(&secret),
                    );
                    let parked = matches!(result, Err(Error::Locked));
                    if parked {
                        return Ok((store.list_credentials()?, true));
                    }
                    result?;
                    Ok::<_, Error>((store.list_credentials()?, false))
                })
                .await;
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    if let Some(editor) = &mut view.credential_editor {
                        editor.busy = false;
                    }
                    match result {
                        Ok((rows, parked)) => {
                            if link {
                                if let Some(host) = &mut view.editor {
                                    if rows.iter().any(|row| {
                                        row.id == id
                                            && host
                                                .profile
                                                .protocol_kind()
                                                .is_some_and(|kind| row.fits(kind))
                                    }) {
                                        host.profile.credential_id = Some(id);
                                        host.login.password = Zeroizing::default();
                                    }
                                }
                            }
                            view.catalog.credentials = rows;
                            view.close_credential_editor(window, cx);
                            if parked {
                                view.credentials_parked(window, cx);
                            } else {
                                view.show_notice(
                                    NoticeKind::Success,
                                    "Saved credential",
                                    false,
                                    cx,
                                );
                            }
                        }
                        Err(error) => {
                            if let Some(editor) = &mut view.credential_editor {
                                editor.error = Some(error.to_string());
                            }
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn credential_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let form = self.credential_editor.as_ref()?;
        let palette = self.palette;
        let key = form.profile.credential_kind() == Some(CredentialKind::SshKey);
        let placeholder = if form.profile.has_secret {
            "(unchanged)"
        } else {
            "Optional"
        };
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(labeled(
                palette,
                "Name",
                self.field(
                    "credential-name",
                    Field::CredentialName,
                    &form.profile.name,
                    "Office admin",
                    cx,
                ),
            ))
            .child(labeled(
                palette,
                "Credential kind",
                div().flex().gap_1().children(
                    [
                        (CredentialKind::Password, "User name and password"),
                        (CredentialKind::SshKey, "SSH key file"),
                    ]
                    .map(|(kind, label)| {
                        button(
                            palette,
                            kind.as_str(),
                            label,
                            form.profile.credential_kind() == Some(kind),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(editor) = &mut this.credential_editor {
                                if !editor.busy && editor.profile.credential_kind() != Some(kind) {
                                    editor.profile.kind = kind.as_str().into();
                                    editor.secret = Zeroizing::default();
                                    cx.notify();
                                }
                            }
                        }))
                    }),
                ),
            ))
            .child(labeled(
                palette,
                "User name",
                self.field(
                    "credential-user",
                    Field::CredentialUser,
                    form.profile.username.as_deref().unwrap_or_default(),
                    "Optional",
                    cx,
                ),
            ))
            .when(!key, |body| {
                body.child(labeled(
                    palette,
                    "Domain",
                    self.field(
                        "credential-domain",
                        Field::CredentialDomain,
                        form.profile.domain.as_deref().unwrap_or_default(),
                        "Optional",
                        cx,
                    ),
                ))
            })
            .when(key, |body| {
                body.child(labeled(
                    palette,
                    "Key file",
                    self.key_path_control(
                        "credential-key",
                        Field::CredentialKey,
                        form.profile.key_path.as_deref().unwrap_or_default(),
                        "Private key path",
                        cx,
                    ),
                ))
            })
            .child(labeled(
                palette,
                if key { "Key passphrase" } else { "Password" },
                self.field(
                    "credential-secret",
                    Field::CredentialSecret,
                    &"*".repeat(form.secret.chars().count()),
                    placeholder,
                    cx,
                ),
            ))
            .children(form.error.as_deref().map(error_line))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        button(palette, "cancel-credential", "Cancel", false).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.close_credential_editor(window, cx)
                            }),
                        ),
                    )
                    .child(
                        button(
                            palette,
                            "save-credential",
                            if form.editing {
                                "Save Credential"
                            } else {
                                "Add Credential"
                            },
                            true,
                        )
                        .when(form.busy || form.profile.name.trim().is_empty(), |button| {
                            button.opacity(0.55).cursor_default()
                        })
                        .when(
                            !form.busy && !form.profile.name.trim().is_empty(),
                            |button| {
                                button.on_click(cx.listener(|this, _, window, cx| {
                                    this.save_credential_editor(window, cx)
                                }))
                            },
                        ),
                    ),
            );
        Some(dialog(
            palette,
            if form.editing {
                "Edit Saved Credential"
            } else {
                "New Saved Credential"
            },
            480.,
            content,
            cx.listener(|this, _, window, cx| this.close_credential_editor(window, cx)),
        ))
    }

    pub(super) fn saved_credentials_view(&self, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child("Saved credentials")
                    .child(
                        button(palette, "new-saved-credential", "New Credential", true).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.open_credential_editor(None, false, window, cx);
                            }),
                        ),
                    ),
            )
            .children(self.catalog.credentials.iter().map(|row| {
                let profile = row.clone();
                let delete = row.clone();
                div()
                    .id(gpui::SharedString::from(row.id.clone()))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(rgb(palette.inset))
                    .child(div().flex_1().truncate().child(row.name.clone()))
                    .child(
                        button(palette, "edit-credential", "Edit", false).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_credential_editor(
                                    Some(profile.clone()),
                                    false,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                    .child(
                        button(palette, "delete-credential", "Delete…", false).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.delete_saved_credential(&delete, window, cx);
                            }),
                        ),
                    )
            }))
            .into_any_element()
    }

    fn delete_saved_credential(
        &mut self,
        row: &CredentialProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = window.prompt(
            PromptLevel::Warning,
            "Delete saved credential?",
            Some(&format!(
                "{} will be removed from the credential picker.",
                row.name
            )),
            &["Cancel", "Delete", "Keep credentials on hosts"],
            cx,
        );
        let id = row.id.clone();
        let store = self.store.clone();
        let credentials = self.credential_store.clone();
        cx.spawn(async move |entity, async_cx| {
            let Ok(choice @ (1 | 2)) = prompt.await else {
                return;
            };
            let result = async_cx
                .background_executor()
                .spawn(async move {
                    vnc_store::delete_credential_profile(&store, &credentials, &id, choice == 2)?;
                    Ok::<_, Error>((store.list_credentials()?, store.list_hosts()?))
                })
                .await;
            let _ = entity.update(async_cx, |view, cx| {
                match result {
                    Ok((credentials, hosts)) => {
                        view.catalog.credentials = credentials;
                        view.hosts = hosts;
                    }
                    Err(error) => view.show_notice(
                        NoticeKind::Error,
                        format!("Could not delete the credential: {error}"),
                        false,
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
