use gpui::{div, prelude::*, rgb, AnyElement, Context, Window};
use vnc_store::Error;
use zeroize::Zeroizing;

use super::{
    overlays::{dialog, NoticeKind},
    view::{button, credential_intro, credential_notice, labeled},
    Field, Library,
};

pub(super) struct UnlockForm {
    pub creating: bool,
    waiting: usize,
    pub password: Zeroizing<String>,
    pub confirm: Zeroizing<String>,
    pub busy: bool,
    error: Option<String>,
}

impl UnlockForm {
    fn ready(&self) -> bool {
        !self.busy
            && !self.password.is_empty()
            && (!self.creating
                || (self.password.chars().count() >= 8 && *self.confirm == *self.password))
    }
}

impl Library {
    pub(super) fn refresh_credential_backend(&self, cx: &mut Context<Self>) {
        let store = self.credential_store.clone();
        cx.spawn(async move |entity, async_cx| {
            let backend = async_cx
                .background_executor()
                .spawn(async move { store.backend() })
                .await;
            let _ = entity.update(async_cx, |view, cx| {
                view.credential_backend = Some(backend);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn request_unlock(&self, window: &Window, cx: &mut Context<Self>) {
        let store = self.credential_store.clone();
        cx.spawn_in(window, async move |entity, cx| {
            let locked = cx
                .background_executor()
                .spawn(async move { store.is_locked() })
                .await;
            let _ = cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    if locked {
                        view.open_unlock(window, cx);
                    } else {
                        view.show_notice(
                            NoticeKind::Success,
                            "Saved passwords are available.",
                            false,
                            cx,
                        );
                    }
                })
            });
        })
        .detach();
    }

    pub(super) fn check_vault_at_start(&self, window: &Window, cx: &mut Context<Self>) {
        let store = self.credential_store.clone();
        cx.spawn_in(window, async move |entity, cx| {
            let needs_unlock = cx
                .background_executor()
                .spawn(async move { store.vault_exists() && store.is_locked() })
                .await;
            if needs_unlock {
                let _ = cx.update(|window, app| {
                    entity.update(app, |view, cx| view.open_unlock(window, cx))
                });
            }
        })
        .detach();
    }

    pub(super) fn credentials_parked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(library) = self.session_windows.library {
            let _ = library.update(cx, |view, window, cx| view.credentials_parked(window, cx));
        } else if self.unlock_declined {
            self.show_notice(
                NoticeKind::Warning,
                "A password is waiting to be saved until you unlock saved passwords.",
                true,
                cx,
            );
        } else {
            self.open_unlock(window, cx);
        }
    }

    pub(super) fn open_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = self.credential_store.parked_saves();
        if let Some(form) = &mut self.unlock {
            form.waiting = waiting;
            cx.notify();
            return;
        }
        self.release_viewer_input(cx);
        self.unlock = Some(UnlockForm {
            creating: !self.credential_store.vault_exists(),
            waiting,
            password: Zeroizing::default(),
            confirm: Zeroizing::default(),
            busy: false,
            error: None,
        });
        self.select(Field::MasterPassword, window, cx);
    }

    pub(super) fn close_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.unlock.as_ref().is_some_and(|form| form.busy) {
            return;
        }
        self.unlock = None;
        self.unlock_declined = true;
        self.reset_tab_focus(window, cx);
        cx.notify();
    }

    pub(super) fn tab_unlock(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.unlock.as_ref().filter(|form| !form.busy) else {
            return;
        };
        let controls = [
            Some(Field::MasterPassword),
            form.creating.then_some(Field::MasterConfirm),
            Some(Field::CancelUnlock),
            form.ready().then_some(Field::SubmitUnlock),
        ];
        let controls: Vec<_> = controls.into_iter().flatten().collect();
        let step = if backwards { controls.len() - 1 } else { 1 };
        let next = controls
            .iter()
            .position(|&field| self.field == Some(field))
            .map_or(0, |index| (index + step) % controls.len());
        self.select(controls[next], window, cx);
    }

    pub(super) fn submit_unlock(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.unlock else { return };
        if !form.ready() {
            return;
        }
        form.busy = true;
        form.error = None;
        let password = std::mem::take(&mut form.password);
        form.confirm = Zeroizing::default();
        let credentials = self.credential_store.clone();
        let store = self.store.clone();
        cx.spawn_in(window, async move |entity, cx| {
            let result = cx.background_executor().spawn(async move {
                let written = credentials.unlock_writing_parked(&password)?;
                let mut updates = Vec::new();
                let mut profile_error = None;
                for id in &written {
                    let mut saved = credentials.load(id)?.unwrap_or_default();
                    let password = saved.has_for(remote_core::ProtocolKind::Vnc) || saved.has_for(remote_core::ProtocolKind::Rdp) || saved.ssh_password.is_some();
                    zeroize::Zeroize::zeroize(&mut saved);
                    if !password { continue; }
                    let update = store.set_host_has_password(id).and_then(|_| store.get_host(id));
                    match update {
                        Ok(Some(host)) => updates.push(host),
                        Ok(None) => {},
                        Err(error) => profile_error = Some(error.to_string()),
                    }
                }
                Ok::<_, Error>((written.len(), updates, profile_error))
            }).await;
            let _ = cx.update(|window, app| entity.update(app, |view, cx| {
                match result {
                    Ok((written, updates, profile_error)) => {
                        view.unlock = None;
                        view.refresh_credential_backend(cx);
                        view.reset_tab_focus(window, cx);
                        for host in updates {
                            view.refresh_host(host);
                        }
                        view.show_notice(NoticeKind::Success, if written > 0 {
                            "Saved passwords are unlocked and the waiting password is saved."
                        } else { "Saved passwords are unlocked." }, false, cx);
                        if let Some(error) = profile_error {
                            view.show_notice(NoticeKind::Error, format!("Could not update the host profile: {error}"), false, cx);
                        }
                    }
                    Err(error) => {
                        if let Some(form) = &mut view.unlock {
                            form.busy = false;
                            form.error = Some(match error {
                                Error::InvalidMasterPassword => "That master password is not the one this file was locked with.".to_owned(),
                                _ => format!("Could not unlock the password file: {error}"),
                            });
                        }
                        view.select(Field::MasterPassword, window, cx);
                    }
                }
                cx.notify();
            }));
        }).detach();
        cx.notify();
    }

    pub(super) fn unlock_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let form = self.unlock.as_ref()?;
        let palette = self.palette;
        let length = form.password.chars().count();
        let waiting = match form.waiting {
            0 => None,
            1 => Some("One password you asked to remember is waiting for this.".to_owned()),
            count => Some(format!(
                "{count} passwords you asked to remember are waiting for this."
            )),
        };
        let message = if form.creating {
            "This computer has no keychain DeskVNC can use, so saved passwords are kept in an encrypted file instead. Choose a master password for it. You will be asked for it once each time DeskVNC starts."
        } else {
            "Saved passwords on this computer are kept in an encrypted file. Enter its master password to use them."
        };
        let label = match (form.creating, form.busy) {
            (true, false) => "Create",
            (true, true) => "Creating…",
            (false, false) => "Unlock",
            (false, true) => "Unlocking…",
        };
        let ready = form.ready();
        let content = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(credential_intro(palette, message, waiting))
            .child(
                labeled(
                    palette,
                    "Master password",
                    self.field(
                        "vault-password",
                        Field::MasterPassword,
                        &"•".repeat(length),
                        "",
                        cx,
                    ),
                )
                .children((form.creating && (1..8).contains(&length)).then(|| {
                    div()
                        .text_color(rgb(palette.secondary))
                        .child("Use at least 8 characters.")
                })),
            )
            .when(form.creating, |body| {
                body.child(
                    labeled(
                        palette,
                        "Type it again",
                        self.field(
                            "vault-confirm",
                            Field::MasterConfirm,
                            &"•".repeat(form.confirm.chars().count()),
                            "",
                            cx,
                        ),
                    )
                    .children(
                        (!form.confirm.is_empty() && *form.confirm != *form.password).then(|| {
                            div()
                                .text_color(rgb(palette.danger))
                                .child("The two passwords differ.")
                        }),
                    ),
                )
            })
            .children(
                form.error
                    .as_deref()
                    .map(|message| credential_notice(palette, message, None, true)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap_2()
                    .pt_1()
                    .child(
                        button(palette, "vault-cancel", "Not now", false)
                            .when(self.field == Some(Field::CancelUnlock), |button| {
                                button.border_color(rgb(palette.accent))
                            })
                            .when(!form.busy, |button| {
                                button.on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.close_unlock(window, cx)
                                    }),
                                )
                            })
                            .when(form.busy, |button| button.opacity(0.45).cursor_default()),
                    )
                    .child(
                        button(palette, "vault-unlock", label, true)
                            .when(self.field == Some(Field::SubmitUnlock), |button| {
                                button.border_color(rgb(palette.primary))
                            })
                            .when(ready, |button| {
                                button.on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.submit_unlock(window, cx)
                                    }),
                                )
                            })
                            .when(!ready, |button| button.opacity(0.45).cursor_default()),
                    ),
            );
        Some(dialog(
            palette,
            if form.creating {
                "Choose a master password"
            } else {
                "Unlock saved passwords"
            },
            460.,
            content,
            cx.listener(|this, _, window, cx| this.close_unlock(window, cx)),
        ))
    }
}
