mod about;
mod app_menu;
mod apple_display_window;
mod boundary;
mod catalog;
mod catalog_view;
mod clipboard;
mod command_palette;
mod connect_options;
mod controls;
mod discovery;
mod editor_graphical;
mod editor_login;
mod editor_protocols;
mod editor_view;
mod files;
mod host_actions;
mod input;
mod metrics_overlay;
mod onboarding;
mod organizer;
mod overlays;
mod pane_view;
mod preferences;
mod quick_connect;
mod saved_credentials;
mod scan_picker;
mod scrollbar;
mod session_input;
mod session_overlay;
mod session_tools;
mod session_windows;
mod ssh_trust;
mod support;
mod tabs;
mod terminal_view;
mod toolbar;
mod unlock;
mod updates;
mod view;
mod view_prefs;
mod workspace;

pub use boundary::Boundary;
pub use catalog::Catalog;
pub use clipboard::ClipboardPolicies;
pub(crate) use onboarding::Theme;

use std::time::{SystemTime, UNIX_EPOCH};
use std::{mem, sync::Arc};

use gpui::{Context, FocusHandle, Window};
use remote_core::{credentials::CredentialKind, ConnectOptions, ProtocolKind};
use remote_session::DriverRegistry;
use tokio::runtime::Runtime;
use vnc_store::{CredentialStore, HostProfile, MachineKey, Store};

use crate::demo::DemoScreen;
use crate::viewer::{Presentation, TrustPrompt, Viewer};
use session_windows::{SessionWindows, WindowMode};
use tabs::{CredentialForm, Origin, SessionSlot, SessionTabs, Target};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Search,
    PaneQuery,
    ScanRange,
    ScanButton,
    CategoryName,
    CommandQuery,
    QuickConnect,
    Name,
    EditorProtocol,
    EditorScreenMode,
    Address,
    Port,
    EditorCredential,
    EditorGroup,
    EditorOs,
    EditorAdvanced,
    EditorCancel,
    EditorSave,
    CredentialName,
    CredentialUser,
    CredentialDomain,
    CredentialKey,
    CredentialSecret,
    EditorUsername,
    EditorDomain,
    EditorPassword,
    WakeMac,
    GatewayHost,
    GatewayUser,
    GatewayPassword,
    TunnelHost,
    TunnelPort,
    TunnelUser,
    TunnelKeyPath,
    TunnelSecret,
    HelpInvite,
    HelpName,
    HelpCodeService,
    ShareNetwork,
    ShareCodeService,
    FileUser,
    FilePort,
    FileName,
    SshKeyPath,
    SshDistro,
    SshSessionName,
    SshCustomCommand,
    SshStartupCommand,
    Username,
    LoginDomain,
    Password,
    RememberLogin,
    CancelLogin,
    SubmitLogin,
    MasterPassword,
    MasterConfirm,
    CancelUnlock,
    SubmitUnlock,
}

struct HostEditor {
    profile: HostProfile,
    scroll: gpui::ScrollHandle,
    port: String,
    editing: bool,
    advanced: bool,
    session: Option<tabs::Id>,
    generation: u64,
    login: editor_login::EditorLogin,
    import_notes: Vec<String>,
    port_touched: bool,
    rdp: editor_protocols::ProtocolSettings<vnc_store::RdpSettings>,
    ssh: editor_protocols::ProtocolSettings<vnc_store::SshSettings>,
    tunnel: editor_protocols::ProtocolSettings<vnc_store::TunnelSettings>,
    tunnel_port: String,
}

pub struct Library {
    focus: FocusHandle,
    demo: bool,
    field: Option<Field>,
    select_all: bool,
    cursor: Option<usize>,
    text_history: input::TextHistory,
    menu_path: Vec<usize>,
    search: String,
    quick_connect: String,
    quick: quick_connect::QuickConnect,
    error: Option<String>,
    store: Arc<Store>,
    credential_store: Arc<CredentialStore>,
    credential_backend: Option<vnc_store::CredentialBackend>,
    hosts: Vec<HostProfile>,
    catalog: Catalog,
    about: about::About,
    command_palette: Option<command_palette::CommandPalette>,
    notices: Vec<overlays::Notice>,
    organizer: organizer::Organizer,
    host_selection: host_actions::HostSelection,
    preferences: Option<preferences::Preferences>,
    preferences_scroll: gpui::ScrollHandle,
    credential_editor: Option<saved_credentials::CredentialEditor>,
    unlock: Option<unlock::UnlockForm>,
    unlock_declined: bool,
    discovery: Option<discovery::DiscoverySession>,
    scan_picker: scan_picker::ScanPicker,
    onboarding: Option<onboarding::Onboarding>,
    palette: onboarding::Palette,
    editor: Option<HostEditor>,
    tabs: SessionTabs,
    session_windows: SessionWindows,
    window_mode: WindowMode,
    drivers: Arc<DriverRegistry>,
    runtime: Arc<Runtime>,
    resize_task: Option<gpui::Task<()>>,
    ssh_trust: Option<ssh_trust::Pending>,
    ssh_check: Option<gpui::Task<()>>,
    ssh_queue: std::collections::VecDeque<ssh_trust::Opening>,
    help_form: Option<boundary::HelpForm>,
    help_task: Option<gpui::Task<()>>,
    confirm_disconnect: bool,
    files: Option<files::Panel>,
    updates: updates::Updates,
    support: Option<support::Support>,
    toolbar_idle: Option<gpui::Task<()>>,
    reconnect_tick: Option<gpui::Task<()>>,
    clipboard_settings: bool,
    connection_info: bool,
}

impl Library {
    pub fn new(
        runtime: Runtime,
        store: Store,
        hosts: Vec<HostProfile>,
        catalog: Catalog,
        drivers: DriverRegistry,
        cx: &mut Context<Self>,
    ) -> Self {
        let credential_store = Arc::new(CredentialStore::new(store.data_dir().to_path_buf()));
        Self::with_resources(
            Arc::new(runtime),
            Arc::new(store),
            credential_store,
            hosts,
            catalog,
            Arc::new(drivers),
            cx,
        )
    }

    fn with_resources(
        runtime: Arc<Runtime>,
        store: Arc<Store>,
        credential_store: Arc<CredentialStore>,
        hosts: Vec<HostProfile>,
        catalog: Catalog,
        drivers: Arc<DriverRegistry>,
        cx: &mut Context<Self>,
    ) -> Self {
        let quick = quick_connect::QuickConnect::load(&store);
        let mode = store.get_setting(WindowMode::KEY).ok().flatten();
        Self {
            focus: cx.focus_handle(),
            demo: false,
            field: None,
            select_all: false,
            cursor: None,
            text_history: input::TextHistory::default(),
            menu_path: Vec::new(),
            search: String::new(),
            quick_connect: String::new(),
            quick,
            error: None,
            store,
            credential_store,
            credential_backend: None,
            hosts,
            catalog,
            about: about::About::default(),
            command_palette: None,
            notices: Vec::new(),
            organizer: organizer::Organizer::default(),
            host_selection: host_actions::HostSelection::default(),
            preferences: None,
            preferences_scroll: gpui::ScrollHandle::new(),
            credential_editor: None,
            unlock: None,
            unlock_declined: false,
            discovery: None,
            scan_picker: scan_picker::ScanPicker::default(),
            onboarding: None,
            palette: onboarding::Palette::for_theme(true),
            editor: None,
            tabs: SessionTabs::default(),
            session_windows: SessionWindows::default(),
            window_mode: WindowMode::from_setting(mode.as_deref()),
            drivers,
            runtime,
            resize_task: None,
            ssh_trust: None,
            ssh_check: None,
            ssh_queue: std::collections::VecDeque::new(),
            help_form: None,
            help_task: None,
            confirm_disconnect: false,
            files: None,
            updates: updates::Updates::default(),
            support: None,
            toolbar_idle: None,
            reconnect_tick: None,
            clipboard_settings: false,
            connection_info: false,
        }
    }

    pub fn show_demo(&mut self, screen: DemoScreen, window: &mut Window, cx: &mut Context<Self>) {
        self.demo = true;
        if !matches!(screen, DemoScreen::Empty | DemoScreen::Loopback(_)) {
            self.refresh_demo_nearby();
        }
        match screen {
            DemoScreen::Edit => {
                let profile = self
                    .hosts
                    .iter()
                    .find(|host| host.id == "demo-office")
                    .cloned();
                self.edit_host(profile, window, cx);
            }
            DemoScreen::New => self.edit_host(None, window, cx),
            DemoScreen::List => self.catalog.list = true,
            DemoScreen::Favorites => {
                self.catalog.filter = catalog::HostFilter::Favorites;
                self.catalog.favorites.insert("demo-mac".into());
            }
            DemoScreen::Loopback(port) => {
                self.quick_connect = format!("127.0.0.1:{port}");
                let result = self.quick_connect(window, cx);
                if let Some(viewer) = self.viewer_mut() {
                    viewer.show_stats = true;
                }
                self.set_result(result, cx);
            }
            DemoScreen::Session | DemoScreen::Authentication => {
                if let Some(profile) = self
                    .hosts
                    .iter()
                    .find(|host| host.id == "demo-mac")
                    .cloned()
                {
                    let result = self.start_host(&profile, window, cx);
                    self.set_result(result, cx);
                }
            }
            DemoScreen::Unlock => self.open_unlock(window, cx),
            _ => {}
        }
    }

    fn edit_host(
        &mut self,
        profile: Option<HostProfile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editing = profile.is_some();
        self.open_editor(profile.unwrap_or_default(), editing, window, cx);
    }

    fn open_editor(
        &mut self,
        profile: HostProfile,
        editing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = tabs::next_id();
        let port_touched = profile
            .protocol_kind()
            .is_some_and(|kind| profile.port != kind.default_port());
        let tunnel = editor_protocols::ProtocolSettings::from_parsed(
            vnc_store::TunnelSettings::parse(profile.ssh_tunnel.as_deref()).map_err(Into::into),
        );
        self.editor = Some(HostEditor {
            port: profile.port.to_string(),
            profile: profile.clone(),
            scroll: gpui::ScrollHandle::new(),
            editing,
            advanced: false,
            session: None,
            generation,
            login: editor_login::EditorLogin::default(),
            import_notes: Vec::new(),
            port_touched,
            rdp: editor_protocols::ProtocolSettings::from_parsed(
                vnc_store::RdpSettings::parse(profile.rdp_settings.as_deref()).and_then(|value| {
                    match value {
                        None if !editing => self.store.rdp_defaults().map(Some),
                        value => Ok(value),
                    }
                }),
            ),
            ssh: editor_protocols::ProtocolSettings::from_parsed(vnc_store::SshSettings::parse(
                profile.ssh_settings.as_deref(),
            )),
            tunnel_port: tunnel
                .value
                .as_ref()
                .map_or_else(|_| String::new(), |value| value.port.to_string()),
            tunnel,
        });
        self.error = None;
        self.catalog.menu = None;
        self.select(Field::Name, window, cx);
        if editing && !self.demo {
            self.load_editor_names(generation, &profile, cx);
        }
    }

    fn dismiss_editor(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        self.catalog.menu = None;
        self.field = None;
        self.error = None;
        cx.notify();
    }

    fn select(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        if self.field != Some(field) {
            self.text_history = input::TextHistory::default();
        }
        self.field = Some(field);
        if field == Field::QuickConnect {
            self.quick.open = true;
        }
        self.select_all = false;
        self.cursor = None;
        self.focus.focus(window);
        cx.notify();
    }

    fn save_host(&mut self, window: &Window, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let Some(editor) = &self.editor else {
            return Ok(());
        };
        let mut profile = editor.profile.clone();
        let kind = profile.protocol_kind();
        let mut typed_username = None;
        let port = || {
            editor
                .port
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0 || kind == Some(ProtocolKind::Boundary))
                .ok_or_else(|| anyhow::anyhow!("Enter a port between 1 and 65535."))
        };
        if let Some(kind) = kind {
            let target =
                remote_session::target::parse_connect_target(&editor.profile.address, Some(kind))?;
            anyhow::ensure!(
                target.protocol.is_none_or(|named| named == kind),
                "The address uses a different connection protocol."
            );
            profile.address = target.address.into_owned();
            profile.port = if target.explicit_port {
                target.port
            } else {
                port()?
            };
            typed_username = target
                .username
                .filter(|_| kind != ProtocolKind::Vnc)
                .map(str::to_owned);
        } else {
            profile.address = profile.address.trim().to_owned();
            anyhow::ensure!(!profile.address.is_empty(), "Enter a host address.");
            profile.port = port()?;
        }
        profile.wol_mac = profile
            .wol_mac
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        if let Some(mac) = &profile.wol_mac {
            vnc_discovery::parse_mac(mac)?;
        }
        profile.friendly_name = profile.friendly_name.trim().to_owned();
        if profile.friendly_name.is_empty() {
            profile.friendly_name = profile.address.clone();
        }
        profile.updated_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
        if kind == Some(ProtocolKind::Rdp) && (editor.rdp.edited || !editor.editing) {
            if let Ok(settings) = &editor.rdp.value {
                if let Some(gateway) = &settings.options.gateway {
                    anyhow::ensure!(
                        !gateway.host.trim().is_empty(),
                        "Enter an RD Gateway address."
                    );
                    anyhow::ensure!(gateway.access_token.is_none(), "This gateway uses an imported access token. Disable the gateway before replacing its settings.");
                }
                profile.rdp_settings = Some(settings.to_json()?);
            }
        }
        if kind == Some(ProtocolKind::Ssh) && editor.ssh.edited {
            if let Ok(settings) = &editor.ssh.value {
                profile.ssh_settings = Some(settings.to_json()?);
            }
        }
        if matches!(kind, Some(ProtocolKind::Vnc | ProtocolKind::Rdp)) && editor.tunnel.edited {
            if let Ok(mut tunnel) = editor.tunnel.value.as_ref().cloned() {
                if tunnel.enabled {
                    tunnel.port = editor
                        .tunnel_port
                        .trim()
                        .parse::<u16>()
                        .ok()
                        .filter(|port| *port > 0)
                        .ok_or_else(|| anyhow::anyhow!("Enter a valid SSH gateway port"))?;
                    anyhow::ensure!(
                        tunnel.auth != vnc_store::TunnelAuth::KeyFile
                            || tunnel
                                .key_path
                                .as_ref()
                                .is_some_and(|path| !path.trim().is_empty()),
                        "Choose an SSH private key file"
                    );
                }
                profile.ssh_tunnel = Some(serde_json::to_string(&tunnel)?);
            }
        }
        self.store.save_host(&profile)?;
        let mut editor = self.editor.take().expect("host editor open");
        let mut login = std::mem::take(&mut editor.login);
        if login.username.is_empty() {
            login.username = typed_username.unwrap_or_default();
        }
        let ssh_auth = editor
            .ssh
            .value
            .as_ref()
            .map(|settings| settings.options.auth)
            .unwrap_or_default();
        self.save_editor_login(login, &profile, ssh_auth, window, cx);
        if let Some(session) = editor
            .session
            .and_then(|id| self.tabs.sessions.get_mut(&id))
        {
            session.viewer.profile_id = Some(profile.id.clone());
            session.viewer.name = profile.friendly_name.clone();
            session.pending_quick_host = false;
        }
        if let Some(existing) = self.hosts.iter_mut().find(|host| host.id == profile.id) {
            *existing = profile;
        } else {
            self.hosts.push(profile);
        }
        self.catalog.menu = None;
        self.field = None;
        Ok(())
    }

    fn start_host(
        &mut self,
        profile: &HostProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.start_host_in(profile, None, window, cx)
    }

    fn start_host_in(
        &mut self,
        profile: &HostProfile,
        target: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.start_saved_host(profile, target, false, window, cx)
    }

    fn start_saved_host(
        &mut self,
        profile: &HostProfile,
        target: Option<Target>,
        reprompt: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let mut options = connect_options::host_options(profile, window, &self.store)?;
        let tunnel = if matches!(options.kind(), ProtocolKind::Vnc | ProtocolKind::Rdp) {
            vnc_store::TunnelSettings::parse(profile.ssh_tunnel.as_deref())?
                .filter(|settings| settings.enabled)
        } else {
            None
        };
        let name = profile.friendly_name.clone();
        let id = profile.id.clone();
        let saved =
            self.hosts.iter().any(|host| host.id == id) || self.store.get_host(&id)?.is_some();
        if self.demo || !saved {
            anyhow::ensure!(
                tunnel.is_none(),
                "Save the profile before connecting through its SSH tunnel."
            );
            let origin = if saved {
                Origin::Saved(id)
            } else if target.is_none() && self.quick.auto_save {
                Origin::Quick
            } else {
                Origin::Unsaved
            };
            return self.start_viewer(name, options, origin, target, window, cx);
        }

        let store = self.store.clone();
        let credentials = self.credential_store.clone();
        let lookup = id.clone();
        cx.spawn_in(window, async move |entity, async_cx| {
            let mut stored = async_cx
                .background_executor()
                .spawn(async move {
                    vnc_store::resolve_host_credentials(&store, &credentials, &lookup)
                        .ok()
                        .flatten()
                })
                .await
                .unwrap_or_default();
            let gateway = tunnel
                .map(|settings| crate::ssh_tunnel::config(settings, &options, &mut stored))
                .transpose();
            connect_options::apply_stored(&mut options, stored);
            if reprompt {
                zeroize::Zeroize::zeroize(&mut options.credentials.password);
            }
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    let origin = Origin::Saved(id);
                    let result = gateway.and_then(|gateway| match gateway {
                        Some(gateway) => {
                            view.prepare_ssh(
                                ssh_trust::Opening {
                                    name,
                                    options,
                                    origin,
                                    target,
                                    config: gateway,
                                    tunnel: true,
                                },
                                window,
                                cx,
                            );
                            Ok(())
                        }
                        None => view.start_viewer(name, options, origin, target, window, cx),
                    });
                    view.set_result(result, cx);
                })
            });
        })
        .detach();
        Ok(())
    }

    fn start_viewer(
        &mut self,
        name: String,
        mut options: ConnectOptions,
        origin: Origin,
        target: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        if options.kind() == ProtocolKind::Vnc {
            let vnc = options.vnc_mut();
            vnc.apple_encoding = self.apple_encoding_preference()?;
            vnc.apple_update_mode = remote_core::AppleUpdateMode::Push;
        }
        let allow_multiple = self.preference("allow_multiple_sessions_per_host", false);
        let machine = MachineKey::new(
            options.kind(),
            origin.profile_id(),
            &options.host,
            options.port,
        );
        if let Some((&id, _)) = self.tabs.sessions.iter().rev().find(|(_, slot)| {
            !allow_multiple
                && !slot.viewer.presentation.closed
                && slot.viewer.machine_key() == machine
        }) {
            if let Some(target) = target {
                self.place_session(id, target, window, cx);
            } else if let Some(target) = self.tabs.target_of(id) {
                self.focus_pane(target, window, cx);
            }
            return Ok(());
        }
        if self.session_windows.library.is_none() {
            if !allow_multiple && self.reuse_session_window(&machine, cx) {
                return Ok(());
            }
            if self.window_mode == WindowMode::Windows && !self.demo && target.is_none() {
                return self.open_session_window(name, options, origin, machine, window, cx);
            }
        }
        if !self.preference("reconnectForever", true) {
            options.reconnect.max_attempts = Some(3);
        }
        if options.kind() == ProtocolKind::Rdp {
            connect_options::prepare_rdp(&mut options, window, &self.store);
        } else if options.kind() == ProtocolKind::Ssh
            && !cx
                .global::<crate::ssh_host_keys::Keys>()
                .contains(&options.host, options.port)
        {
            self.check_ssh_key(name, options, origin, target, window, cx);
            return Ok(());
        }
        options.cert_pins = self.store.connection_pins(&options.host, options.port)?;
        if let Some(gateway) = options
            .rdp_options()
            .and_then(|options| options.gateway.as_ref())
        {
            let scheme = remote_core::pins::PinScheme::RdgTls;
            let pin = self.store.get_cert_pin(
                &gateway.host,
                gateway.effective_port(),
                scheme.as_str(),
            )?;
            options
                .cert_pins
                .set(scheme, pin.map(|pin| pin.sha256_spki));
        }
        let driver = self
            .drivers
            .get(options.kind())
            .ok_or_else(|| anyhow::anyhow!("No driver is available for this connection"))?;
        let connecting_host = origin.profile_id().map(str::to_owned);
        let view_prefs = self.connection_view_preferences(&options, connecting_host.is_some());
        view_prefs.apply_options(&mut options);
        let profile = connecting_host
            .as_ref()
            .and_then(|id| self.store.get_host(id).ok().flatten());
        let terminal = options.ssh_options().map(|_| {
            profile
                .as_ref()
                .and_then(|profile| {
                    vnc_store::SshSettings::parse(profile.ssh_settings.as_deref())
                        .ok()
                        .flatten()
                })
                .unwrap_or_default()
        });
        let id = tabs::next_id();
        let (mut viewer, mut updates) = Viewer::start(
            &self.runtime,
            window,
            driver.as_ref(),
            id,
            name,
            options,
            terminal,
        )?;
        clipboard::restore_policy(&viewer, &self.store, cx);
        viewer.show_remote_cursor = self.preference("showRemoteCursor", true);
        viewer.local_cursor = crate::viewer::LocalCursor::from_setting(
            self.store
                .get_setting("localCursor")
                .ok()
                .flatten()
                .as_deref(),
        );
        if let Some(profile) = profile {
            viewer.fit = match profile.scaling_mode.as_str() {
                "fit" => remote_input::FrameFit::Fill,
                "actual" => remote_input::FrameFit::ActualSize,
                _ => remote_input::FrameFit::AspectFit,
            };
            viewer
                .input
                .set_physical_keys(profile.keyboard_mode == "scancode");
            if viewer.kind() == ProtocolKind::Rdp
                && !window.is_fullscreen()
                && vnc_store::RdpSettings::parse(profile.rdp_settings.as_deref())
                    .ok()
                    .flatten()
                    .is_some_and(|profile| profile.fullscreen)
            {
                window.toggle_fullscreen();
            }
        }
        view_prefs.apply_viewer(&mut viewer);
        viewer.profile_id.clone_from(&connecting_host);
        let updates_task = cx.spawn_in(window, async move |entity, async_cx| {
            while updates.changed().await.is_ok() {
                let latest = updates.borrow_and_update().clone();
                let result = async_cx.update(|window, app| {
                    entity.update(app, |library, cx| library.present(id, latest, window, cx))
                });
                if !matches!(result, Ok(Ok(()))) {
                    break;
                }
            }
        });
        let credentials = CredentialForm {
            domain: viewer.login_domain.clone().unwrap_or_default(),
            ..CredentialForm::default()
        };
        let replaced = target.and_then(|target| {
            self.tabs
                .workspaces
                .get_mut(&target.tab)
                .and_then(|workspace| workspace.root.pane_mut(target.pane))
                .and_then(|pane| {
                    if pane.session.is_some_and(|id| {
                        self.tabs
                            .sessions
                            .get(&id)
                            .is_some_and(|slot| slot.viewer.presentation.closed)
                    }) {
                        pane.session.take()
                    } else {
                        None
                    }
                })
        });
        if let Some(replaced) = replaced {
            self.drop_session(replaced, window);
        }
        let target = self.tabs.open(
            id,
            SessionSlot {
                viewer,
                credentials,
                error: None,
                connecting_host,
                pending_quick_host: matches!(origin, Origin::Quick),
                thumbnail: None,
                _updates: updates_task,
            },
            target,
        );
        self.focus_pane(target, window, cx);
        Ok(())
    }

    fn present(
        &mut self,
        id: tabs::Id,
        latest: Presentation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clipboard_opt_in = self.tabs.active_session_id() == Some(id)
            && window.is_window_active()
            && self.clipboard_sync_enabled(cx);
        let Some(slot) = self.tabs.sessions.get_mut(&id) else {
            return;
        };
        let viewer = &mut slot.viewer;
        let mut updated_host = None;
        if latest.closed {
            slot.pending_quick_host = false;
        } else if (latest.frame.is_some() || latest.terminal.is_some() && latest.input_ready)
            && mem::take(&mut slot.pending_quick_host)
        {
            let (host, port) = &viewer.endpoint;
            match self.store.adopt_endpoint_for(viewer.kind(), host, *port) {
                Ok(profile) => {
                    viewer.profile_id = Some(profile.id.clone());
                    slot.connecting_host = Some(profile.id);
                }
                Err(error) => slot.error = Some(error.to_string()),
            }
        }
        if latest.connected {
            if let Some(profile_id) = slot.connecting_host.take() {
                let result = self
                    .store
                    .touch_connected(&profile_id)
                    .and_then(|_| self.store.get_host(&profile_id));
                match result {
                    Ok(Some(updated)) => updated_host = Some(updated),
                    Ok(None) => {}
                    Err(error) => slot.error = Some(error.to_string()),
                }
            }
        }
        clipboard::update_remote_clipboard(viewer, &latest, clipboard_opt_in, cx);
        let previous = &viewer.presentation;
        if !latest.input_ready
            || latest.frame.is_none() && latest.terminal.is_none()
            || latest.input_epoch != previous.input_epoch
            || latest.facts.size != previous.facts.size
            || latest.trust.is_some()
            || latest.credentials.is_some()
            || latest.mac_session.is_some()
        {
            if let Err(error) = viewer.input.release() {
                slot.error = Some(error.to_string());
            }
        }
        let credentials_changed = previous.credential_epoch != latest.credential_epoch
            || previous.credentials.is_some() != latest.credentials.is_some();
        if credentials_changed {
            let request = latest.credentials.as_ref();
            if let Some(request) = request.filter(|_| slot.credentials.username.is_empty()) {
                slot.credentials.username = request.username_hint.clone().unwrap_or_default();
            }
            viewer.credential_prompt.set_request(request.cloned());
            zeroize::Zeroize::zeroize(&mut slot.credentials.password);
            if request.is_some() {
                slot.error = None;
            }
        }
        if latest.metrics.map(|sample| sample.tick) != previous.metrics.map(|sample| sample.tick) {
            viewer.paint_sample = latest
                .metrics
                .map(|_| viewer.paint_meter.borrow_mut().sample());
        }
        let previous = mem::replace(&mut viewer.presentation, latest);
        if let Some(layout) = &viewer.presentation.apple_displays {
            if layout.can_select && previous.apple_displays.as_ref() != Some(layout) {
                let absent = |id| !layout.displays.iter().any(|d| d.id == id);
                let removed = viewer.display.is_some_and(absent)
                    || layout.selected.is_some_and(absent)
                    || previous
                        .apple_displays
                        .as_ref()
                        .and_then(|old| old.selected)
                        .is_some_and(absent);
                if removed {
                    viewer.display = None;
                }
                let restore = previous.apple_displays.is_none() && viewer.display.is_some();
                if (removed || restore) && viewer.display != layout.selected {
                    if let Err(error) = viewer.command(remote_core::ClientCommand::Apple(
                        remote_core::AppleCommand::SelectDisplay(viewer.display),
                    )) {
                        slot.error = Some(error.to_string());
                    }
                }
            }
            if previous.apple_displays.is_none() {
                if let Err(error) = viewer.update_apple_density(window.scale_factor()) {
                    slot.error = Some(error.to_string());
                }
            }
        } else {
            viewer.apple_viewer_density = None;
        }
        let reconnect_changed = previous.retrying != viewer.presentation.retrying
            || viewer.presentation.retrying
                && previous.state_since != viewer.presentation.state_since;
        let input_became_ready = viewer.can_enable_input()
            && (!previous.input_ready
                || previous.input_epoch != viewer.presentation.input_epoch
                || previous.facts.size != viewer.presentation.facts.size
                || previous.frame.is_none() && viewer.presentation.frame.is_some()
                || previous.terminal.is_none() && viewer.presentation.terminal.is_some());
        if let Some(cursor) = &previous.cursor {
            if viewer
                .presentation
                .cursor
                .as_ref()
                .is_none_or(|current| current.image != cursor.image)
            {
                let _ = window.drop_image(cursor.image.clone());
            }
        }
        if previous.frame != viewer.presentation.frame
            || previous.input_ready != viewer.presentation.input_ready
        {
            let replaced = (previous.frame != viewer.presentation.frame)
                .then(|| previous.frame.clone())
                .flatten();
            if let Some(image) = &replaced {
                image.drop_replaced(viewer.presentation.frame.as_deref(), window);
            }
            self.update_library_preview(replaced, cx);
        }
        if credentials_changed && self.tabs.active_session_id() == Some(id) {
            self.reset_tab_focus(window, cx);
        }
        if reconnect_changed && self.tabs.active_session_id() == Some(id) {
            self.track_reconnect_status(window, cx);
        }
        if input_became_ready && self.tabs.active_session_id() == Some(id) {
            self.activate_viewer_input(window, cx);
        }
        if previous.input_ready
            && self.tabs.active_session_id() == Some(id)
            && self
                .viewer()
                .is_some_and(|viewer| !viewer.presentation.input_ready)
            && self
                .catalog
                .menu
                .is_some_and(catalog::Menu::in_session_toolbar)
        {
            self.catalog.menu = None;
        }
        if self.catalog.menu == Some(catalog::Menu::Displays)
            && self.tabs.active_session_id() == Some(id)
            && self.viewer().is_some_and(|v| v.display_choices().len() < 2)
        {
            self.catalog.menu = None;
            self.arm_toolbar(window, cx);
        }
        if let Some(host) = updated_host {
            self.publish_host(host, cx);
        }
        self.persist_accepted_credentials(id, &previous, window, cx);
        self.capture_thumbnail(id, window, cx);
        if !previous.input_ready
            && self.tabs.active_session_id() == Some(id)
            && self
                .viewer()
                .is_some_and(|viewer| viewer.presentation.input_ready)
        {
            self.arm_toolbar(window, cx);
        }
        cx.notify();
    }

    pub(super) fn retry_viewer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let Some(slot) = self.active_session() else {
            return Ok(());
        };
        if !slot.viewer.can_retry() {
            return Ok(());
        }
        if !slot.viewer.presentation.closed {
            return slot
                .viewer
                .command(remote_core::ClientCommand::ReconnectNow);
        }
        let viewer = &slot.viewer;
        let saved = viewer
            .profile_id
            .as_ref()
            .map(|id| self.store.get_host(id))
            .transpose()?
            .flatten();
        let (host, port) = viewer.endpoint.clone();
        let name = viewer.name.clone();
        let kind = viewer.kind();
        let reprompt = remote_session::credentials::reprompt_after_failure(
            kind,
            &viewer.presentation.facts.state,
        );
        let ssh_user = viewer.ssh_user.clone();
        let target = self.focused_pane();
        if let Some(saved) = saved {
            return self.start_saved_host(&saved, target, reprompt, window, cx);
        }
        let options = match kind {
            ProtocolKind::Vnc => connect_options::quick_vnc(host, port),
            ProtocolKind::Rdp => ConnectOptions::rdp(host, port),
            ProtocolKind::Ssh => {
                let mut options = ConnectOptions::ssh(host, port);
                options.credentials.username = ssh_user;
                options
            }
            ProtocolKind::Boundary if !host.starts_with("boundary-") => {
                let mut options = ConnectOptions::boundary(host);
                options.port = port;
                options
            }
            _ => anyhow::bail!("This connection cannot be retried."),
        };
        self.start_viewer(name, options, Origin::Unsaved, target, window, cx)
    }

    fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session_windows.library.is_some() {
            window.remove_window();
        } else if let Some(target) = self.focused_pane() {
            self.close_pane(target, window, cx);
        }
    }

    fn set_result(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        let error = result.err().map(|error| error.to_string());
        if let Some(slot) = self.active_session_mut() {
            slot.error = error;
        } else {
            self.error = error;
        }
        cx.notify();
    }

    fn trust_viewer(&mut self, prompt: &TrustPrompt, remember: bool) -> anyhow::Result<()> {
        let Some(viewer) = self.viewer() else {
            return Ok(());
        };
        viewer.trust(prompt, remember)?;
        if remember {
            let (host, port) = if prompt.scheme == remote_core::pins::PinScheme::RdgTls {
                viewer
                    .gateway_endpoint
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("No gateway for this certificate"))?
            } else {
                &viewer.endpoint
            };
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
            self.store.save_cert_pin(&vnc_store::CertPin {
                host: host.clone(),
                port: *port,
                scheme: prompt.scheme.as_str().into(),
                sha256_spki: prompt.fingerprint.clone(),
                subject: prompt.subject.clone(),
                first_trusted_at: now,
                last_seen_at: now,
                security_type: None,
            })?;
        }
        Ok(())
    }

    fn persist_accepted_credentials(
        &mut self,
        id: tabs::Id,
        previous: &Presentation,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.tabs.sessions.get_mut(&id) else {
            return;
        };
        let viewer = &mut slot.viewer;
        let latest = &viewer.presentation;
        if latest.closed
            || latest
                .credentials
                .as_ref()
                .is_some_and(|_| previous.credential_epoch != latest.credential_epoch)
        {
            viewer.pending_credentials = None;
            return;
        }
        if !latest.credentials_accepted {
            return;
        }
        let Some((username, password)) = viewer.pending_credentials.take() else {
            return;
        };
        let store = self.store.clone();
        let credential_store = self.credential_store.clone();
        let profile_id = viewer.profile_id.clone();
        let (host, port) = viewer.endpoint.clone();
        let protocol = viewer.kind();
        let login_domain = viewer.login_domain.clone();
        cx.spawn_in(window, async move |entity, async_cx| {
            let result = async_cx
                .background_executor()
                .spawn(async move {
                    let mut profile = match profile_id {
                        Some(id) => store.get_host(&id)?.ok_or_else(|| {
                            vnc_store::Error::InvalidData("Host profile was removed".into())
                        })?,
                        None => store.adopt_endpoint_for(protocol, &host, port)?,
                    };
                    let mut credentials = match credential_store.load(&profile.id) {
                        Ok(credentials) => credentials.unwrap_or_default(),
                        Err(vnc_store::Error::Locked) => vnc_store::StoredCredentials::default(),
                        Err(error) => return Err(error),
                    };
                    match protocol {
                        ProtocolKind::Vnc => {
                            credentials.set_vnc_credential(username.as_deref(), &password)
                        }
                        ProtocolKind::Rdp => {
                            credentials.rdp_user = username;
                            credentials.rdp_domain = login_domain;
                            credentials.rdp_password = Some(password.to_string());
                        }
                        ProtocolKind::Ssh => {
                            credentials.set_ssh_identity(username.as_deref(), &password)
                        }
                        _ => return Ok(profile),
                    }
                    credential_store.save(&profile.id, &credentials)?;
                    store.set_host_has_password(&profile.id)?;
                    profile.has_password = true;
                    Ok::<_, vnc_store::Error>(profile)
                })
                .await;
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    match result {
                        Ok(profile) => view.publish_host(profile, cx),
                        Err(vnc_store::Error::Locked) => view.credentials_parked(window, cx),
                        Err(error) => view.show_notice(
                            overlays::NoticeKind::Error,
                            format!("Could not save credentials: {error}"),
                            false,
                            cx,
                        ),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn refresh_host(&mut self, profile: HostProfile) {
        if let Some(existing) = self.hosts.iter_mut().find(|host| host.id == profile.id) {
            *existing = profile;
        } else {
            self.hosts.push(profile);
        }
    }

    fn publish_host(&mut self, profile: HostProfile, cx: &mut Context<Self>) {
        if let Some(library) = self.session_windows.library {
            let _ = library.update(cx, |view, _, cx| {
                view.refresh_host(profile);
                cx.notify();
            });
        } else {
            self.refresh_host(profile);
        }
    }

    fn submit_credentials(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.active_session_mut() else {
            return;
        };
        let Some(request) = slot.viewer.credential_prompt.pending() else {
            return;
        };
        let form = &mut slot.credentials;
        let can_remember = matches!(
            slot.viewer.kind(),
            ProtocolKind::Vnc | ProtocolKind::Rdp | ProtocolKind::Ssh
        );
        let username = (request.kind == CredentialKind::UsernameAndPassword)
            .then(|| form.username.trim().to_owned());
        let domain = (slot.viewer.kind() == ProtocolKind::Rdp)
            .then(|| form.domain.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let result = if username.as_ref().is_some_and(String::is_empty) || form.password.is_empty()
        {
            Err(anyhow::anyhow!("Enter the requested credentials."))
        } else {
            let pending = (form.remember && can_remember).then(|| {
                (
                    username.clone(),
                    zeroize::Zeroizing::new(form.password.clone()),
                )
            });
            let wire_username =
                remote_session::credentials::rdp_login_name(username, domain.as_deref());
            slot.viewer
                .provide_credentials(wire_username, &mut form.password)
                .inspect(|&sent| {
                    if sent {
                        slot.viewer.pending_credentials = pending;
                        slot.viewer.login_domain = domain;
                    }
                })
        };
        if matches!(result, Ok(true)) {
            self.field = None;
            self.text_history = input::TextHistory::default();
        }
        self.set_result(result.map(|_| ()), cx);
    }

    fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.active_session_mut() else {
            return;
        };
        let result = slot
            .viewer
            .command(remote_core::ClientCommand::CancelCredentials);
        if result.is_ok() {
            slot.viewer.credential_prompt.set_request(None);
            zeroize::Zeroize::zeroize(&mut slot.credentials.password);
            self.field = None;
            self.text_history = input::TextHistory::default();
        }
        self.set_result(result, cx);
    }
}
