use std::sync::Arc;

use boundary_driver::BoundaryDriver;
use gpui::{div, prelude::*, AnyElement, Context, Window};
use remote_core::ConnectOptions;
use zeroize::Zeroizing;

use super::{
    editor_view::labeled,
    overlays::dialog,
    tabs::Origin,
    view::{button, error_line},
    Field, Library,
};

pub struct Boundary(pub Arc<BoundaryDriver>);

impl gpui::Global for Boundary {}

#[derive(Default)]
pub(super) struct HelpForm {
    pub invite: Zeroizing<String>,
    pub name: String,
    pub service: String,
    error: Option<String>,
}

impl Library {
    pub fn observe_boundary_pairings(
        &mut self,
        mut events: tokio::sync::mpsc::Receiver<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let store = self.store.clone();
        cx.spawn(async move |entity, async_cx| {
            while let Some((machine, name)) = events.recv().await {
                let store = store.clone();
                let outcome = async_cx
                    .background_executor()
                    .spawn(async move {
                        if !machine.bytes().all(|byte| byte.is_ascii_hexdigit())
                            || machine.len() != 64
                        {
                            return Err(vnc_store::Error::InvalidData(
                                "Invalid paired Boundary computer ID".into(),
                            ));
                        }
                        let mut profile = store.adopt_endpoint_for(
                            remote_core::ProtocolKind::Boundary,
                            &machine,
                            0,
                        )?;
                        if !name.trim().is_empty() {
                            profile.friendly_name = name;
                            store.save_host(&profile)?;
                        }
                        Ok(profile)
                    })
                    .await;
                let _ = entity.update(async_cx, |view, cx| {
                    match outcome {
                        Ok(profile) => view.publish_host(profile, cx),
                        Err(error) => view.show_notice(
                            super::overlays::NoticeKind::Error,
                            format!("Could not save paired computer: {error}"),
                            false,
                            cx,
                        ),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn open_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_viewer_input(cx);
        self.help_form = Some(HelpForm {
            name: self
                .store
                .get_setting("boundary_helper_name")
                .ok()
                .flatten()
                .unwrap_or_default(),
            ..HelpForm::default()
        });
        self.select(Field::HelpInvite, window, cx);
    }

    pub(super) fn close_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.help_task = None;
        self.help_form = None;
        self.reset_tab_focus(window, cx);
        cx.notify();
    }

    pub(super) fn submit_help(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.help_task.is_some() {
            return;
        }
        let Some(form) = &mut self.help_form else {
            return;
        };
        let name = form.name.trim().to_owned();
        let invite = Zeroizing::new(form.invite.trim().to_owned());
        if name.is_empty()
            || name.len() > 80
            || name.chars().any(char::is_control)
            || invite.is_empty()
        {
            form.error = Some("Enter your name and the invitation or support code.".into());
            cx.notify();
            return;
        }
        form.error = None;
        let service = form.service.trim().to_owned();
        let driver = cx.global::<Boundary>().0.clone();
        let task = tokio_util::task::AbortOnDropHandle::new(self.runtime.spawn(async move {
            let ticket = if invite.starts_with("boundary1:") {
                invite.to_string()
            } else {
                boundary_codes::Client::new(&service)?
                    .resolve(&invite)
                    .await?
            };
            driver.prepare(ticket, name)
        }));
        self.help_task = Some(cx.spawn_in(window, async move |entity, async_cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    view.help_task = None;
                    match result {
                        Ok(token) => {
                            if let Some(form) = &view.help_form {
                                let _ = view
                                    .store
                                    .set_setting("boundary_helper_name", form.name.trim());
                            }
                            view.close_help(window, cx);
                            let result = view.start_viewer(
                                "Boundary support".into(),
                                ConnectOptions::boundary(&token),
                                Origin::Unsaved,
                                None,
                                window,
                                cx,
                            );
                            if result.is_err() {
                                cx.global::<Boundary>().0.forget(&token);
                            }
                            view.set_result(result, cx);
                        }
                        Err(error) => {
                            if let Some(form) = &mut view.help_form {
                                form.error = Some(error.to_string());
                            }
                        }
                    }
                    cx.notify();
                })
            });
        }));
        cx.notify();
    }

    pub(super) fn help_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let form = self.help_form.as_ref()?;
        let palette = self.palette;
        let busy = self.help_task.is_some();
        Some(dialog(
            palette,
            "Help someone",
            525.,
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    button(
                        palette,
                        "boundary-machine",
                        "Connect to a computer by ID",
                        false,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_help(window, cx);
                        this.open_editor(
                            vnc_store::HostProfile {
                                protocol: "boundary".into(),
                                port: 0,
                                ..Default::default()
                            },
                            false,
                            window,
                            cx,
                        );
                    })),
                )
                .child(labeled(
                    palette,
                    "Your name",
                    self.field(
                        "help-name",
                        Field::HelpName,
                        &form.name,
                        "Name shown to the person you help",
                        cx,
                    ),
                ))
                .child(labeled(
                    palette,
                    "Invitation or code",
                    self.field(
                        "help-invite",
                        Field::HelpInvite,
                        &"•".repeat(form.invite.chars().count()),
                        "Paste the invitation or code",
                        cx,
                    ),
                ))
                .child(labeled(
                    palette,
                    "Code service",
                    self.field(
                        "help-service",
                        Field::HelpCodeService,
                        &form.service,
                        "Optional",
                        cx,
                    ),
                ))
                .children(form.error.as_deref().map(error_line))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(button(palette, "help-cancel", "Cancel", false).on_click(
                            cx.listener(|this, _, window, cx| this.close_help(window, cx)),
                        ))
                        .child(
                            button(
                                palette,
                                "help-connect",
                                if busy { "Connecting…" } else { "Connect" },
                                true,
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.submit_help(window, cx)),
                            ),
                        ),
                ),
            cx.listener(|this, _, window, cx| this.close_help(window, cx)),
        ))
    }
}
