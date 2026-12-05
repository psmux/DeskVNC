use std::{sync::Arc, time::Duration};

use gpui::{div, prelude::*, rgb, AnyElement, Context, Window};
use remote_core::ConnectOptions;
use ssh_transport::{check_host_key, Error, SshConfig, SshTunnel};

use super::{
    overlays::dialog,
    tabs::{Origin, Target},
    view::button,
    Library,
};
use crate::ssh_host_keys::Keys;

pub(super) struct Pending {
    opening: Opening,
    key_type: String,
    fingerprint: String,
}

pub(super) struct Opening {
    pub name: String,
    pub options: ConnectOptions,
    pub origin: Origin,
    pub target: Option<Target>,
    pub config: SshConfig,
    pub tunnel: bool,
}

impl Library {
    pub(super) fn check_ssh_key(
        &mut self,
        name: String,
        options: ConnectOptions,
        origin: Origin,
        target: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut config = SshConfig::new(options.host.clone(), String::new());
        config.port = options.port;
        self.prepare_ssh(
            Opening {
                name,
                options,
                origin,
                target,
                config,
                tunnel: false,
            },
            window,
            cx,
        );
    }

    pub(super) fn prepare_ssh(
        &mut self,
        mut opening: Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ssh_trust.is_some() || self.ssh_check.is_some() {
            self.ssh_queue.push_back(opening);
            return;
        }
        let keys = cx.global::<Keys>().pins.clone();
        let config = opening.config.clone();
        let tunnel = opening.tunnel;
        self.ssh_trust = None;
        let request = tokio_util::task::AbortOnDropHandle::new(self.runtime.spawn(async move {
            tokio::time::timeout(Duration::from_secs(15), async move {
                if tunnel {
                    SshTunnel::connect(config, keys).await.map(Some)
                } else {
                    check_host_key(&config, Arc::new(keys)).await.map(|()| None)
                }
            })
            .await
        }));
        self.ssh_check = Some(cx.spawn_in(window, async move |entity, async_cx| {
            let result = request.await;
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    view.ssh_check = None;
                    match result {
                        Ok(Ok(Ok(tunnel))) => {
                            if let Some(tunnel) = tunnel {
                                crate::ssh_tunnel::apply(&mut opening.options, tunnel);
                            }
                            let result = view.start_viewer(
                                opening.name,
                                opening.options,
                                opening.origin,
                                opening.target,
                                window,
                                cx,
                            );
                            view.set_result(result, cx);
                        }
                        Ok(Ok(Err(Error::HostKeyUnknown {
                            key_type,
                            fingerprint,
                            ..
                        }))) => {
                            view.ssh_trust = Some(Pending {
                                opening,
                                key_type,
                                fingerprint,
                            });
                        }
                        Ok(Ok(Err(error))) => view.set_result(Err(error.into()), cx),
                        _ => view
                            .set_result(Err(anyhow::anyhow!("SSH host key check timed out")), cx),
                    }
                    view.check_next_ssh(window, cx);
                    cx.notify();
                })
            });
        }));
        self.release_viewer_input(cx);
        cx.notify();
    }

    fn check_next_ssh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ssh_trust.is_none() && self.ssh_check.is_none() {
            if let Some(opening) = self.ssh_queue.pop_front() {
                self.prepare_ssh(opening, window, cx);
            }
        }
    }

    pub(super) fn dismiss_ssh_trust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ssh_trust = None;
        self.ssh_check = None;
        self.check_next_ssh(window, cx);
        cx.notify();
    }

    pub(super) fn ssh_trust_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let palette = self.palette;
        let close = cx.listener(|this, _, window, cx| this.dismiss_ssh_trust(window, cx));
        if let Some(request) = &self.ssh_trust {
            return Some(dialog(
                palette,
                "Verify SSH host key",
                510.,
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(ssh_transport::host_port(
                        &request.opening.config.host,
                        request.opening.config.port,
                    ))
                    .child("Verify the fingerprint before trusting this server.")
                    .child(request.key_type.clone())
                    .child(
                        div()
                            .text_color(rgb(palette.secondary))
                            .child(request.fingerprint.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                button(palette, "ssh-trust-cancel", "Cancel", false).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.dismiss_ssh_trust(window, cx)
                                    }),
                                ),
                            )
                            .child(
                                button(palette, "ssh-trust-accept", "Trust and Connect", true)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let Some(request) = this.ssh_trust.take() else {
                                            return;
                                        };
                                        let result = cx
                                            .global::<Keys>()
                                            .trust(
                                                &this.store,
                                                &request.opening.config.host,
                                                request.opening.config.port,
                                                &request.key_type,
                                                &request.fingerprint,
                                            )
                                            .map(|()| {
                                                this.prepare_ssh(request.opening, window, cx);
                                            });
                                        this.set_result(result, cx);
                                        this.check_next_ssh(window, cx);
                                    })),
                            ),
                    ),
                close,
            ));
        }
        self.ssh_check.as_ref()?;
        Some(dialog(
            palette,
            "Connecting",
            420.,
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child("Checking the SSH host key…")
                .child(
                    button(palette, "ssh-check-cancel", "Cancel", false).on_click(
                        cx.listener(|this, _, window, cx| this.dismiss_ssh_trust(window, cx)),
                    ),
                ),
            close,
        ))
    }
}
