use gpui::{deferred, div, prelude::*, px, AnyElement, Context, Window};

use super::{catalog::Menu, overlays::NoticeKind, view::button, Library};

impl Library {
    pub(super) fn open_sidecar_terminal(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(viewer) = self.viewer() else { return };
        let address = viewer.endpoint.0.clone();
        let profile_id = viewer.profile_id.clone();
        let name = format!("{} · Terminal", viewer.name);
        let store = self.store.clone();
        let credentials = self.credential_store.clone();
        cx.spawn_in(window, async move |entity, async_cx| {
            let result = async_cx
                .background_executor()
                .spawn(async move {
                    let mut options =
                        remote_core::ConnectOptions::ssh(address, ssh_transport::DEFAULT_SSH_PORT);
                    options.ssh_mut().multiplexer = remote_core::MultiplexerKind::Tmux;
                    if let Some(id) = profile_id {
                        if let Some(profile) = store.get_host(&id)? {
                            if let Some(settings) = vnc_store::SshSettings::parse(
                                vnc_store::effective_ssh_settings(&store, &profile).as_deref(),
                            )? {
                                options.ssh_mut().auth = settings.options.auth;
                                options.ssh_mut().key_path = settings.options.key_path;
                            }
                        }
                        if let Some(mut stored) =
                            vnc_store::resolve_host_credentials(&store, &credentials, &id)?
                        {
                            if options.ssh_options().is_some_and(|options| {
                                options.auth == remote_core::SshAuthKind::Agent
                            }) && stored.ssh_password.is_none()
                            {
                                stored.ssh_password = stored.ssh_passphrase.take();
                            }
                            super::connect_options::apply_stored(&mut options, stored);
                        }
                    }
                    Ok::<_, anyhow::Error>(options)
                })
                .await;
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    let result = result.and_then(|options| {
                        view.start_viewer(
                            name,
                            options,
                            super::tabs::Origin::Unsaved,
                            None,
                            window,
                            cx,
                        )
                    });
                    view.set_result(result, cx);
                })
            });
        })
        .detach();
    }

    pub(super) fn request_disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .viewer()
            .is_some_and(|viewer| !viewer.presentation.closed)
            && self.preference("confirmDisconnect", true)
        {
            self.release_viewer_input(cx);
            self.confirm_disconnect = true;
            cx.notify();
        } else {
            self.close_viewer(window, cx);
        }
    }

    pub(super) fn disconnect_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let viewer = self.viewer().filter(|_| self.confirm_disconnect)?;
        let palette = self.palette;
        Some(super::overlays::dialog(
            palette,
            "Disconnect",
            390.,
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(format!("Disconnect from {}?", viewer.name))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            button(palette, "disconnect-cancel", "Cancel", false).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.confirm_disconnect = false;
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            button(palette, "disconnect-confirm", "Disconnect", true).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.confirm_disconnect = false;
                                    this.close_viewer(window, cx);
                                }),
                            ),
                        ),
                ),
            cx.listener(|this, _, _, cx| {
                this.confirm_disconnect = false;
                cx.notify();
            }),
        ))
    }

    pub(super) fn capture_thumbnail(
        &mut self,
        session: super::tabs::Id,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.demo || !self.preference("captureThumbs", true) {
            return;
        }
        let Some(slot) = self.tabs.sessions.get_mut(&session) else {
            return;
        };
        if slot.thumbnail.is_some()
            || !slot.viewer.presentation.input_ready
            || slot.viewer.profile_id.is_none()
            || slot.viewer.presentation.frame.is_none()
        {
            return;
        }
        let store = self.store.clone();
        slot.thumbnail = Some(cx.spawn_in(window, async move |entity, async_cx| {
            async_cx
                .background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let Ok(Ok(Some((profile, frame)))) = async_cx.update(|_, app| {
                entity.update(app, |view, _| {
                    if !view.preference("captureThumbs", true) {
                        return None;
                    }
                    let slot = view.tabs.sessions.get(&session)?;
                    if !slot.viewer.presentation.input_ready {
                        return None;
                    }
                    slot.viewer
                        .profile_id
                        .clone()
                        .zip(slot.viewer.presentation.frame.clone())
                })
            }) else {
                return;
            };
            let id = profile.clone();
            let result = async_cx
                .background_executor()
                .spawn(async move {
                    let rgba = frame.rgba()?;
                    store.save_thumbnail(&id, &rgba, frame.width.into(), frame.height.into())?;
                    Ok::<_, anyhow::Error>(())
                })
                .await;
            if result.is_ok() {
                let _ = async_cx.update(|_, app| {
                    entity.update(app, |view, cx| {
                        gpui::ImageSource::from(view.store.thumbnail_path(&profile))
                            .remove_asset(cx);
                        cx.notify();
                    })
                });
            }
        }));
    }

    pub(super) fn display_menu(
        &self,
        viewer: &crate::viewer::Viewer,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        use super::app_menu::Command;
        let screens = viewer.display_choices();
        if screens.len() < 2 {
            return None;
        }
        let palette = self.palette;
        let open = self.catalog.menu == Some(Menu::Displays);
        let options = open.then(|| {
            let separate = viewer
                .presentation
                .apple_displays
                .as_ref()
                .is_some_and(|layout| layout.can_select);
            let split = self.has_display_windows(cx);
            let displays = std::iter::once((None, "All Displays".to_owned(), String::new())).chain(
                screens.into_iter().enumerate().map(|(index, (id, w, h))| {
                    (
                        Some(id),
                        format!("Display {}", index + 1),
                        format!("{w} × {h}"),
                    )
                }),
            );
            let row = || {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .whitespace_nowrap()
            };
            deferred(
                self.session_popup()
                    .right_0()
                    .w(px(224.))
                    .children(displays.map(|(id, label, size)| {
                        row()
                            .id(("display", id.map_or(0, |id| u64::from(id) + 1)))
                            .cursor_pointer()
                            .hover(|style| style.bg(gpui::rgb(palette.selected)))
                            .child(div().w(px(12.)).child(if viewer.active_display() == id {
                                "✓"
                            } else {
                                ""
                            }))
                            .child(div().flex_1().child(label))
                            .child(div().text_color(gpui::rgb(palette.secondary)).child(size))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.run_menu(Command::Display(id), window, cx);
                            }))
                    }))
                    .when(separate || split, |menu| {
                        menu.child(div().my_1().h(px(1.)).bg(gpui::rgb(palette.outline)))
                            .child(
                                row()
                                    .id("display-windows")
                                    .cursor_pointer()
                                    .hover(|style| style.bg(gpui::rgb(palette.selected)))
                                    .child(div().w(px(12.)))
                                    .child(if split {
                                        "Join Windows"
                                    } else {
                                        "Separate Windows"
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.run_menu(
                                            if split {
                                                Command::JoinDisplays
                                            } else {
                                                Command::SeparateDisplays
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                    }),
            )
            .with_priority(2)
        });
        Some(
            div()
                .relative()
                .child(
                    self.session_tool_button("session-displays", "monitor", "Displays", open)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Displays, cx)),
                        ),
                )
                .children(options)
                .into_any_element(),
        )
    }

    pub(super) fn select_session_display(&mut self, id: Option<u32>, cx: &mut Context<Self>) {
        self.release_viewer_input(cx);
        let Some(viewer) = self.viewer() else { return };
        if viewer
            .presentation
            .apple_displays
            .as_ref()
            .is_some_and(|layout| layout.can_select)
        {
            if let Err(error) = viewer.command(remote_core::ClientCommand::Apple(
                remote_core::AppleCommand::SelectDisplay(id),
            )) {
                self.set_result(Err(error), cx);
                return;
            }
        }
        self.close_display_windows(cx);
        if let Some(viewer) = self.viewer_mut() {
            viewer.display = id;
            viewer.pan_pointer.set(None);
            let result = self.update_session_view(|settings| settings.set_display(id));
            self.set_result(result, cx);
        }
    }

    pub(super) fn save_screenshot(&self, window: &Window, cx: &mut Context<Self>) {
        let Some(viewer) = self.viewer() else { return };
        let Some(frame) = viewer.presentation.frame.clone() else {
            return;
        };
        let directory = directories::UserDirs::new()
            .and_then(|dirs| dirs.download_dir().map(std::path::Path::to_path_buf));
        let directory = directory
            .as_deref()
            .unwrap_or_else(|| self.store.data_dir());
        let host_name: String = viewer
            .name
            .chars()
            .take(80)
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                    character
                } else {
                    '_'
                }
            })
            .collect();
        let now = super::SystemTime::now()
            .duration_since(super::UNIX_EPOCH)
            .map_or(0, |time| time.as_millis());
        let filename = format!("{host_name}-{now}.png");
        let picker = cx.prompt_for_new_path(directory, Some(&filename));
        cx.spawn_in(window, async move |entity, async_cx| {
            let file = match picker.await {
                Ok(Ok(Some(path))) => path,
                Ok(Err(error)) => {
                    let _ = async_cx.update(|_, app| {
                        entity.update(app, |view, cx| {
                            view.show_notice(
                                NoticeKind::Error,
                                format!("Could not select a screenshot file: {error}"),
                                false,
                                cx,
                            )
                        })
                    });
                    return;
                }
                _ => return,
            };
            let result = async_cx
                .background_executor()
                .spawn(async move {
                    let pixels = frame.rgba()?;
                    image::save_buffer_with_format(
                        file,
                        &pixels,
                        u32::from(frame.width),
                        u32::from(frame.height),
                        image::ColorType::Rgba8,
                        image::ImageFormat::Png,
                    )?;
                    Ok::<_, anyhow::Error>(())
                })
                .await;
            let _ = async_cx.update(|_, app| {
                entity.update(app, |view, cx| match result {
                    Ok(()) => view.show_notice(NoticeKind::Success, "Screenshot saved", false, cx),
                    Err(error) => view.show_notice(
                        NoticeKind::Error,
                        format!("Could not save screenshot: {error}"),
                        false,
                        cx,
                    ),
                })
            });
        })
        .detach();
    }
}
