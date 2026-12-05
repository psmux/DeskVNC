use gpui::{div, prelude::*, px, rgb, AnyElement, Context, Div};
use remote_core::{
    AudioMode, GatewayOptions, GatewayTransport, MonitorPolicy, MultiplexerKind, NlaPolicy,
    RdpColorDepth, RdpResolution, SshAuthKind,
};

use super::{
    controls::checkbox,
    editor_view::labeled,
    view::{button, error_line},
    Field, HostEditor, Library,
};

pub(super) struct ProtocolSettings<T> {
    pub value: Result<T, vnc_store::Error>,
    pub edited: bool,
}

impl<T: Default> ProtocolSettings<T> {
    pub fn from_parsed(parsed: vnc_store::Result<Option<T>>) -> Self {
        Self {
            value: parsed.map(Option::unwrap_or_default),
            edited: false,
        }
    }

    pub fn edit(&mut self) -> Option<&mut T> {
        let value = self.value.as_mut().ok()?;
        self.edited = true;
        Some(value)
    }
}

impl Library {
    pub(super) fn tunnel_editor(&self, editor: &HostEditor, cx: &Context<Self>) -> AnyElement {
        use vnc_store::TunnelAuth;
        let settings = match &editor.tunnel.value {
            Ok(value) => value,
            Err(error) => {
                return error_line(&format!("Could not read SSH tunnel settings: {error}"))
                    .into_any_element()
            }
        };
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.editor_toggle(
                "ssh-tunnel",
                "Connect through an SSH tunnel",
                settings.enabled,
                |editor, enabled| {
                    if let Some(tunnel) = editor.tunnel.edit() {
                        tunnel.enabled = enabled;
                    }
                },
                cx,
            ))
            .when(settings.enabled, |fields| {
                fields
                    .child(
                        div()
                            .grid()
                            .grid_cols(2)
                            .gap_2()
                            .child(labeled(
                                palette,
                                "SSH gateway",
                                self.field(
                                    "tunnel-host",
                                    Field::TunnelHost,
                                    &settings.host,
                                    "Same as the computer",
                                    cx,
                                ),
                            ))
                            .child(labeled(
                                palette,
                                "SSH port",
                                self.field(
                                    "tunnel-port",
                                    Field::TunnelPort,
                                    &editor.tunnel_port,
                                    "22",
                                    cx,
                                ),
                            ))
                            .child(labeled(
                                palette,
                                "SSH user",
                                self.field(
                                    "tunnel-user",
                                    Field::TunnelUser,
                                    &settings.user,
                                    "Same as your local username",
                                    cx,
                                ),
                            )),
                    )
                    .child(self.editor_choices(
                        "Authentication",
                        settings.auth.clone(),
                        &[
                            (TunnelAuth::Stored, "Stored password"),
                            (TunnelAuth::KeyFile, "Key file"),
                            (TunnelAuth::Agent, "SSH agent"),
                        ],
                        |editor, auth| {
                            if let Some(tunnel) = editor.tunnel.edit() {
                                tunnel.auth = auth;
                            }
                        },
                        cx,
                    ))
                    .when(settings.auth == TunnelAuth::KeyFile, |fields| {
                        fields.child(labeled(
                            palette,
                            "Private key file",
                            self.key_path_control(
                                "tunnel-key",
                                Field::TunnelKeyPath,
                                settings.key_path.as_deref().unwrap_or_default(),
                                "SSH key path",
                                cx,
                            ),
                        ))
                    })
                    .when(settings.auth != TunnelAuth::Agent, |fields| {
                        fields.child(labeled(
                            palette,
                            if settings.auth == TunnelAuth::KeyFile {
                                "SSH key passphrase"
                            } else {
                                "SSH password"
                            },
                            self.field(
                                "tunnel-secret",
                                Field::TunnelSecret,
                                &"•".repeat(editor.login.tunnel_secret.chars().count()),
                                "Optional",
                                cx,
                            ),
                        ))
                    })
            })
            .into_any_element()
    }

    pub(super) fn rdp_options_editor(&self, editor: &HostEditor, cx: &Context<Self>) -> AnyElement {
        let settings = match &editor.rdp.value {
            Ok(value) => value,
            Err(error) => {
                return error_line(&format!(
                    "Could not read the Remote Desktop settings: {error}"
                ))
                .into_any_element()
            }
        };
        let rdp = &settings.options;
        let palette = self.palette;
        let base = div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_2()
            .child(
                div()
                    .text_color(rgb(palette.primary))
                    .child("Remote Desktop"),
            )
            .child(self.editor_choices(
                "Desktop resolution",
                rdp.resolution,
                &[
                    (
                        RdpResolution::FollowWindow,
                        "Match This Window, and Keep Matching",
                    ),
                    (
                        RdpResolution::WindowAtConnect,
                        "Match This Window When Connecting",
                    ),
                    (
                        RdpResolution::Fixed {
                            width: 1280,
                            height: 720,
                        },
                        "1280 × 720",
                    ),
                    (
                        RdpResolution::Fixed {
                            width: 1366,
                            height: 768,
                        },
                        "1366 × 768",
                    ),
                    (
                        RdpResolution::Fixed {
                            width: 1600,
                            height: 900,
                        },
                        "1600 × 900",
                    ),
                    (
                        RdpResolution::Fixed {
                            width: 1920,
                            height: 1080,
                        },
                        "1920 × 1080",
                    ),
                    (
                        RdpResolution::Fixed {
                            width: 2560,
                            height: 1440,
                        },
                        "2560 × 1440",
                    ),
                    (
                        RdpResolution::Fixed {
                            width: 3440,
                            height: 1440,
                        },
                        "3440 × 1440",
                    ),
                    (
                        RdpResolution::Fixed {
                            width: 3840,
                            height: 2160,
                        },
                        "3840 × 2160",
                    ),
                ],
                |editor, value| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.options.resolution = value;
                    }
                },
                cx,
            ))
            .child(self.editor_choices(
                "Color depth",
                rdp.color_depth,
                &[
                    (RdpColorDepth::Auto, "Auto"),
                    (RdpColorDepth::Bpp15, "15-bit"),
                    (RdpColorDepth::Bpp16, "16-bit"),
                    (RdpColorDepth::Bpp24, "24-bit"),
                    (RdpColorDepth::Bpp32, "32-bit"),
                ],
                |editor, value| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.options.color_depth = value;
                    }
                },
                cx,
            ))
            .child(self.editor_choices(
                "Monitors",
                rdp.monitors.clone(),
                &[
                    (MonitorPolicy::Primary, "Primary display"),
                    (MonitorPolicy::All, "All displays"),
                ],
                |editor, value| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.options.monitors = value;
                    }
                },
                cx,
            ))
            .child(self.editor_choices(
                "Audio",
                rdp.audio,
                &[
                    (AudioMode::PlayLocally, "Play on this computer"),
                    (AudioMode::LeaveAtServer, "Play on remote computer"),
                    (AudioMode::Off, "Do not play"),
                ],
                |editor, value| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.options.audio = value;
                    }
                },
                cx,
            ))
            .child(self.editor_toggle(
                "rdp-scale",
                "Match local display scaling",
                rdp.match_local_scale,
                |editor, state| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.options.match_local_scale = state;
                    }
                },
                cx,
            ))
            .child(self.editor_toggle(
                "rdp-fullscreen",
                "Start in fullscreen",
                settings.fullscreen,
                |editor, state| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.fullscreen = state;
                    }
                },
                cx,
            ))
            .child(self.editor_toggle(
                "rdp-clipboard",
                "Share my clipboard",
                settings.clipboard,
                |editor, state| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.clipboard = state;
                    }
                },
                cx,
            ))
            .child(self.editor_toggle(
                "rdp-console",
                "Connect to the console session",
                settings.console_session,
                |editor, state| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.console_session = state;
                    }
                },
                cx,
            ))
            .child(self.editor_choices(
                "Network Level Authentication",
                rdp.nla,
                &[
                    (NlaPolicy::Required, "Require NLA"),
                    (NlaPolicy::AllowFallback, "Allow TLS fallback"),
                ],
                |editor, value| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.options.nla = value;
                    }
                },
                cx,
            ))
            .child(self.editor_toggle(
                "rdp-legacy-tls",
                "Allow legacy TLS",
                rdp.legacy_tls,
                |editor, state| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.options.legacy_tls = state;
                    }
                },
                cx,
            ))
            .child(self.editor_toggle(
                "use-rdp-gateway",
                "Use an RD Gateway",
                rdp.gateway.is_some(),
                |editor, use_gateway| {
                    if let Some(rdp) = editor.rdp.edit() {
                        rdp.options.gateway = use_gateway.then(|| GatewayOptions::new(""));
                    }
                },
                cx,
            ));
        base.when_some(rdp.gateway.as_ref(), |body, gateway| {
            body.child(labeled(
                palette,
                "Gateway address",
                self.field(
                    "rdp-gateway-host",
                    Field::GatewayHost,
                    &gateway.host,
                    "gateway.example.com",
                    cx,
                ),
            ))
            .child(self.editor_choices(
                "Gateway transport",
                gateway.transport,
                &[
                    (GatewayTransport::Auto, "Auto"),
                    (GatewayTransport::Http, "HTTP"),
                ],
                |editor, selected| {
                    if let Some(gateway) = editor
                        .rdp
                        .edit()
                        .and_then(|rdp| rdp.options.gateway.as_mut())
                    {
                        gateway.transport = selected;
                    }
                },
                cx,
            ))
            .child(self.editor_toggle(
                "gateway-separate",
                "Use a separate gateway account",
                gateway.separate_credentials,
                |editor, separate| {
                    if let Some(gateway) = editor
                        .rdp
                        .edit()
                        .and_then(|rdp| rdp.options.gateway.as_mut())
                    {
                        gateway.separate_credentials = separate;
                    }
                },
                cx,
            ))
            .when(
                gateway.separate_credentials && gateway.access_token.is_none(),
                |body| {
                    body.child(labeled(
                        palette,
                        "Gateway user name",
                        self.field(
                            "gateway-user",
                            Field::GatewayUser,
                            gateway.username.as_deref().unwrap_or_default(),
                            "DOMAIN\\user",
                            cx,
                        ),
                    ))
                    .child(labeled(
                        palette,
                        "Gateway password",
                        self.field(
                            "gateway-password",
                            Field::GatewayPassword,
                            &"*".repeat(editor.login.gateway_password.chars().count()),
                            "(unchanged)",
                            cx,
                        ),
                    ))
                },
            )
        })
        .into_any_element()
    }

    pub(super) fn ssh_options_editor(&self, editor: &HostEditor, cx: &Context<Self>) -> AnyElement {
        let settings = match &editor.ssh.value {
            Ok(value) => value,
            Err(error) => {
                return error_line(&format!("Could not read the terminal settings: {error}"))
                    .into_any_element()
            }
        };
        let ssh = &settings.options;
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_2()
            .child(div().text_color(rgb(palette.primary)).child("SSH terminal"))
            .child(self.editor_choices(
                "Authentication",
                ssh.auth,
                &[
                    (SshAuthKind::Password, "Password"),
                    (SshAuthKind::KeyFile, "Key file"),
                    (SshAuthKind::Agent, "SSH agent"),
                ],
                |editor, value| {
                    if let Some(ssh) = editor.ssh.edit() {
                        ssh.options.auth = value;
                    }
                },
                cx,
            ))
            .when(
                ssh.auth == SshAuthKind::KeyFile && editor.profile.credential_id.is_none(),
                |body| {
                    body.child(labeled(
                        palette,
                        "Key file",
                        self.key_path_control(
                            "ssh-key-path",
                            Field::SshKeyPath,
                            ssh.key_path.as_deref().unwrap_or_default(),
                            "Private key path",
                            cx,
                        ),
                    ))
                },
            )
            .child(self.editor_toggle(
                "ssh-wsl",
                "Use Windows Subsystem for Linux (WSL)",
                ssh.wsl,
                |editor, state| {
                    if let Some(ssh) = editor.ssh.edit() {
                        ssh.options.wsl = state;
                    }
                },
                cx,
            ))
            .when(ssh.wsl, |body| {
                body.child(labeled(
                    palette,
                    "Distribution",
                    self.field(
                        "wsl-distro",
                        Field::SshDistro,
                        ssh.wsl_distro.as_deref().unwrap_or_default(),
                        "Default distribution",
                        cx,
                    ),
                ))
            })
            .child(self.editor_choices(
                "Multiplexer",
                ssh.multiplexer,
                &[
                    (MultiplexerKind::Auto, "Auto"),
                    (MultiplexerKind::None, "None"),
                    (MultiplexerKind::Psmux, "psmux"),
                    (MultiplexerKind::Tmux, "tmux"),
                    (MultiplexerKind::Screen, "screen"),
                    (MultiplexerKind::Zellij, "zellij"),
                    (MultiplexerKind::Custom, "Custom"),
                ],
                |editor, value| {
                    if let Some(ssh) = editor.ssh.edit() {
                        ssh.options.multiplexer = value;
                    }
                },
                cx,
            ))
            .when(ssh.multiplexer != MultiplexerKind::None, |body| {
                body.child(labeled(
                    palette,
                    "Session name",
                    self.field(
                        "ssh-session-name",
                        Field::SshSessionName,
                        &ssh.session_name,
                        "deskvnc",
                        cx,
                    ),
                ))
            })
            .when(ssh.multiplexer == MultiplexerKind::Custom, |body| {
                body.child(labeled(
                    palette,
                    "Custom command",
                    self.field(
                        "ssh-custom",
                        Field::SshCustomCommand,
                        ssh.custom_command.as_deref().unwrap_or_default(),
                        "{session}",
                        cx,
                    ),
                ))
            })
            .child(self.editor_toggle(
                "ssh-fallback",
                "Fall back to a plain shell",
                ssh.fallback_to_shell,
                |editor, state| {
                    if let Some(ssh) = editor.ssh.edit() {
                        ssh.options.fallback_to_shell = state;
                    }
                },
                cx,
            ))
            .child(labeled(
                palette,
                "Startup command",
                self.field(
                    "ssh-startup",
                    Field::SshStartupCommand,
                    ssh.startup_command.as_deref().unwrap_or_default(),
                    "Optional",
                    cx,
                ),
            ))
            .child(self.editor_choices(
                "Terminal font size",
                settings.font_size,
                &[(10, "10"), (13, "13"), (16, "16"), (20, "20")],
                |editor, value| {
                    if let Some(ssh) = editor.ssh.edit() {
                        ssh.font_size = value;
                    }
                },
                cx,
            ))
            .child(self.editor_choices(
                "Scrollback",
                settings.scrollback,
                &[(1000, "1,000"), (10_000, "10,000"), (50_000, "50,000")],
                |editor, value| {
                    if let Some(ssh) = editor.ssh.edit() {
                        ssh.scrollback = value;
                    }
                },
                cx,
            ))
            .into_any_element()
    }

    fn editor_choices<T: PartialEq + Clone + 'static>(
        &self,
        label: &'static str,
        current: T,
        options: &[(T, &'static str)],
        apply: fn(&mut HostEditor, T),
        cx: &Context<Self>,
    ) -> Div {
        let palette = self.palette;
        labeled(
            palette,
            label,
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(options.iter().map(|(value, caption)| {
                    let active = *value == current;
                    let value = value.clone();
                    button(palette, caption, *caption, active)
                        .px_2()
                        .h(px(26.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(editor) = &mut this.editor {
                                apply(editor, value.clone());
                                cx.notify();
                            }
                        }))
                })),
        )
    }

    fn editor_toggle(
        &self,
        id: &'static str,
        label: &'static str,
        current: bool,
        apply: fn(&mut HostEditor, bool),
        cx: &Context<Self>,
    ) -> AnyElement {
        checkbox(self.palette, id, label, current, false)
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(editor) = &mut this.editor {
                    apply(editor, !current);
                    cx.notify();
                }
            }))
            .into_any_element()
    }
}
