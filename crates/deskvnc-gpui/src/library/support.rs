use std::time::Duration;

use boundary_provision::network::{self, Profile};
use boundary_session::{Approval, Event, Session};
use gpui::{div, prelude::*, AnyElement, ClipboardItem, Context, Task, Window};
use tokio::sync::oneshot;
use zeroize::{Zeroize, Zeroizing};

use super::{
    editor_view::labeled,
    overlays::dialog,
    view::{button, error_line},
    Field, Library,
};

struct Request {
    name: String,
    peer: String,
    answer: oneshot::Sender<Approval>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NetworkMode {
    Automatic,
    Private,
    Relay,
}

struct Code {
    lease: Option<boundary_codes::Lease>,
    runtime: tokio::runtime::Handle,
}

impl Drop for Code {
    fn drop(&mut self) {
        let _runtime = self.runtime.enter();
        self.lease = None;
    }
}

pub(super) struct Support {
    displays: Vec<boundary_platform::Display>,
    display: Option<u32>,
    session: Option<Session>,
    request: Option<Request>,
    invitation: Zeroizing<String>,
    code: Option<Code>,
    publish: Option<Task<()>>,
    poll: Option<Task<()>>,
    connected: bool,
    control: bool,
    status: String,
    error: Option<String>,
    network: NetworkMode,
    pub network_value: String,
    pub code_service: String,
    show_network: bool,
}

impl Support {
    fn new() -> Self {
        let (displays, error) = boundary_platform::displays().map_or_else(
            |error| (Vec::new(), Some(error.to_string())),
            |displays| (displays, None),
        );
        let (network, network_value, network_error) = match network::load() {
            Ok(Profile::Automatic) => (NetworkMode::Automatic, String::new(), None),
            Ok(Profile::Private { address }) => (NetworkMode::Private, address.to_string(), None),
            Ok(Profile::Relay { url }) => (NetworkMode::Relay, url, None),
            Err(error) => (
                NetworkMode::Automatic,
                String::new(),
                Some(error.to_string()),
            ),
        };
        Self {
            display: displays.first().map(|display| display.id),
            displays,
            session: None,
            request: None,
            invitation: Zeroizing::default(),
            code: None,
            publish: None,
            poll: None,
            connected: false,
            control: false,
            status: "Choose a display to share.".into(),
            error: error.or(network_error),
            network,
            network_value,
            code_service: String::new(),
            show_network: false,
        }
    }

    fn stop(&mut self) {
        self.request = None;
        if let Some(session) = self.session.take() {
            session.stop();
        }
        self.publish = None;
        self.code = None;
        self.invitation.zeroize();
        self.connected = false;
        self.control = false;
        self.status = "Screen sharing is off.".into();
    }

    fn profile(&self) -> anyhow::Result<Profile> {
        let profile = match self.network {
            NetworkMode::Automatic => Profile::Automatic,
            NetworkMode::Private => Profile::Private {
                address: self.network_value.trim().parse()?,
            },
            NetworkMode::Relay => Profile::Relay {
                url: self.network_value.trim().to_owned(),
            },
        };
        profile.check_local()?;
        Ok(profile)
    }
}

impl Library {
    pub(super) fn open_support(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_viewer_input(cx);
        self.support = Some(Support::new());
        self.reset_tab_focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_support(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut support) = self.support.take() {
            support.stop();
        }
        self.reset_tab_focus(window, cx);
        cx.notify();
    }

    fn start_sharing(&mut self, window: &Window, cx: &mut Context<Self>) {
        let no_relays = self.preference("boundary_never_relay", false);
        let Some(support) = &mut self.support else {
            return;
        };
        if support.session.is_some() {
            return;
        }
        if !boundary_platform::screen_permission() {
            support.error = Some("Screen Recording permission is needed to share.".into());
            cx.notify();
            return;
        }
        let Some(display) = support.display else {
            support.error = Some("No display found to share.".into());
            cx.notify();
            return;
        };
        let network = match support.profile().and_then(|profile| {
            network::save(&profile)?;
            Ok(profile)
        }) {
            Ok(network) => network,
            Err(error) => {
                support.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let mut options = network.options();
        if no_relays {
            options.relay = false;
            options.relay_url = None;
        }
        let code_service = support.code_service.trim().to_owned();
        let publish_to = (!code_service.is_empty()
            || matches!(network, Profile::Automatic)
                && !boundary_codes::default_service().is_empty())
        .then_some(code_service);
        support.error = None;
        support.status = "Creating your invitation…".into();
        {
            let _runtime = self.runtime.enter();
            support.session = Some(boundary_session::host(options, move || {
                boundary_platform::open(display)
            }));
        }
        support.poll = Some(cx.spawn_in(window, async move |entity, async_cx| {
            let timer = async_cx.background_executor().clone();
            loop {
                let result = async_cx.update(|window, app| {
                    entity.update(app, |view, cx| {
                        view.poll_support(publish_to.as_deref(), window, cx)
                    })
                });
                if !matches!(result, Ok(Ok(true))) {
                    break;
                }
                timer.timer(Duration::from_millis(150)).await;
            }
        }));
        self.field = None;
        cx.notify();
    }

    fn poll_support(
        &mut self,
        publish_to: Option<&str>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(support) = &mut self.support else {
            return false;
        };
        let Some(session) = support.session.as_mut() else {
            return false;
        };
        let mut changed = false;
        let mut invitation = None;
        let mut finished = None;
        while let Ok(event) = session.events.try_recv() {
            changed = true;
            match event {
                Event::Status(status) => support.status = status,
                Event::Invitation(ticket) => {
                    support.invitation = Zeroizing::new(ticket);
                    invitation = publish_to
                        .map(|service| (support.invitation.to_string(), service.to_owned()));
                    support.status = "Waiting for your helper.".into();
                }
                Event::Approval {
                    name, peer, answer, ..
                } => {
                    support.request = Some(Request { name, peer, answer });
                }
                Event::Connected { control, .. } => {
                    support.request = None;
                    support.publish = None;
                    support.code = None;
                    support.invitation.zeroize();
                    invitation = None;
                    support.connected = true;
                    support.control = control;
                    support.status = "Your display is being shared.".into();
                }
                Event::Control(control) => support.control = control,
                Event::Finished(result) => finished = Some(result),
                _ => {}
            }
        }
        if support
            .request
            .as_ref()
            .is_some_and(|request| request.answer.is_closed())
        {
            support.request = None;
            changed = true;
        }
        if let Some(result) = finished {
            support.stop();
            support.error = result.err().map(|error| error.to_string());
            cx.notify();
            return false;
        }
        if let Some((ticket, service)) = invitation {
            let runtime = self.runtime.handle().clone();
            let job = tokio_util::task::AbortOnDropHandle::new(self.runtime.spawn(async move {
                let lease = boundary_codes::Client::new(&service)?
                    .register(ticket)
                    .await?;
                Ok::<_, anyhow::Error>(Code {
                    lease: Some(lease),
                    runtime,
                })
            }));
            support.publish = Some(cx.spawn_in(window, async move |entity, async_cx| {
                let result = job
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result);
                let _ = async_cx.update(|_, app| {
                    entity.update(app, |view, cx| {
                        let Some(support) = &mut view.support else {
                            return;
                        };
                        support.publish = None;
                        match result {
                            Ok(lease) => support.code = Some(lease),
                            Err(error) => support.error = Some(error.to_string()),
                        }
                        cx.notify();
                    })
                });
            }));
        }
        if changed {
            cx.notify();
        }
        true
    }

    pub(super) fn support_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let support = self.support.as_ref()?;
        let palette = self.palette;
        let controls = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(support.status.clone())
            .children(support.error.as_deref().map(error_line))
            .when(support.session.is_none(), |body| {
                body.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(support.displays.iter().map(|display| {
                            let id = display.id;
                            button(
                                palette,
                                "share-display",
                                display.name.clone(),
                                support.display == Some(id),
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Some(support) = &mut this.support {
                                        support.display = Some(id);
                                    }
                                    cx.notify();
                                },
                            ))
                        })),
                )
                .child(
                    button(
                        palette,
                        "share-network",
                        "Connection Options",
                        support.show_network,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(support) = &mut this.support {
                            support.show_network = !support.show_network;
                        }
                        cx.notify();
                    })),
                )
                .when(support.show_network, |body| {
                    let modes = [
                        (NetworkMode::Automatic, "Automatic"),
                        (NetworkMode::Private, "Private Interface"),
                        (NetworkMode::Relay, "Custom Relay"),
                    ];
                    body.child(div().flex().flex_wrap().gap_2().children(modes.map(
                        |(mode, label)| {
                            button(palette, label, label, support.network == mode).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(support) = &mut this.support {
                                        if support.network != mode {
                                            support.network = mode;
                                            support.network_value.clear();
                                        }
                                    }
                                    cx.notify();
                                }),
                            )
                        },
                    )))
                    .when(support.network != NetworkMode::Automatic, |body| {
                        body.child(labeled(
                            palette,
                            if support.network == NetworkMode::Private {
                                "Local IP address"
                            } else {
                                "Relay URL"
                            },
                            self.field(
                                "share-network-value",
                                Field::ShareNetwork,
                                &support.network_value,
                                "",
                                cx,
                            ),
                        ))
                    })
                    .child(labeled(
                        palette,
                        "Code service",
                        self.field(
                            "share-code-service",
                            Field::ShareCodeService,
                            &support.code_service,
                            "Optional",
                            cx,
                        ),
                    ))
                })
                .child(
                    button(palette, "supports-share", "Share this display", true).on_click(
                        cx.listener(|this, _, window, cx| this.start_sharing(window, cx)),
                    ),
                )
                .when(!boundary_platform::screen_permission(), |controls| {
                    controls.child(
                        button(
                            palette,
                            "share-screen-permission",
                            "Open Screen Recording Permission",
                            false,
                        )
                        .on_click(|_, _, _| boundary_platform::request_screen_permission()),
                    )
                })
            })
            .when(!support.invitation.is_empty(), |body| {
                body.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button(palette, "share-copy-invitation", "Copy Invitation", false)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(support) = &this.support {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            support.invitation.to_string(),
                                        ));
                                    }
                                })),
                        )
                        .children(
                            support
                                .code
                                .as_ref()
                                .and_then(|code| code.lease.as_ref())
                                .map(|lease| {
                                    let code = lease.display();
                                    button(
                                        palette,
                                        "share-copy-code",
                                        format!("Copy Code {code}"),
                                        true,
                                    )
                                    .on_click(
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                code.clone(),
                                            ))
                                        },
                                    )
                                }),
                        ),
                )
            })
            .children(support.request.as_ref().map(|request| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(format!("{} is asking to connect.", request.name))
                    .child(request.peer.clone())
                    .child(
                        div().flex().flex_wrap().gap_2().children(
                            [
                                ("Deny", false, Approval::Deny),
                                ("Allow Viewing", false, Approval::View),
                                ("Allow Control", true, Approval::Control),
                            ]
                            .into_iter()
                            .map(|(label, primary, approval)| {
                                let answer = match approval {
                                    Approval::Deny => 0,
                                    Approval::View => 1,
                                    Approval::Control => 2,
                                };
                                button(palette, label, label, primary).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let Some(request) = this
                                            .support
                                            .as_mut()
                                            .and_then(|support| support.request.take())
                                        else {
                                            return;
                                        };
                                        let approval = match answer {
                                            2 if boundary_platform::input_permission() => {
                                                Approval::Control
                                            }
                                            1 => Approval::View,
                                            _ => Approval::Deny,
                                        };
                                        let _ = request.answer.send(approval);
                                        cx.notify();
                                    },
                                ))
                            }),
                        ),
                    )
            }))
            .when(support.connected && support.control, |body| {
                body.child(
                    button(palette, "remove-helper-control", "Take Back Control", true).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(support) = &mut this.support {
                                if let Some(session) = &support.session {
                                    session.set_control(false);
                                }
                                support.control = false;
                            }
                            cx.notify();
                        }),
                    ),
                )
            })
            .when(support.session.is_some(), |body| {
                body.child(
                    button(palette, "stop-sharing", "Stop Sharing", false).on_click(cx.listener(
                        |this, _, _, cx| {
                            if let Some(support) = &mut this.support {
                                support.stop();
                            }
                            cx.notify();
                        },
                    )),
                )
            });
        Some(dialog(
            palette,
            "Get help",
            540.,
            controls,
            cx.listener(|this, _, window, cx| this.close_support(window, cx)),
        ))
    }
}
