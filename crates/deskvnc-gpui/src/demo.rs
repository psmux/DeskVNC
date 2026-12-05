use std::path::PathBuf;

use anyhow::{bail, Context as _, Result};
use vnc_store::{CredentialProfile, HostProfile, Store};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DemoScreen {
    Library,
    Edit,
    New,
    List,
    Favorites,
    Empty,
    Session,
    Authentication,
    Unlock,
    Loopback(u16),
}

pub struct Demo {
    pub screen: DemoScreen,
    pub data_dir: PathBuf,
    pub capture: bool,
}

impl Demo {
    pub fn from_args() -> Result<Option<Self>> {
        let mut args = std::env::args_os().skip(1);
        let Some(command) = args.next() else {
            return Ok(None);
        };
        anyhow::ensure!(
            command == "--demo",
            "Usage: deskvnc-gpui [--demo SCREEN DATA_DIR [--capture]]"
        );
        let screen = args.next().and_then(|value| value.into_string().ok());
        let data_dir = args
            .next()
            .map(PathBuf::from)
            .context("Choose a directory for the demo database.")?;
        let screen = match screen.as_deref() {
            Some("library") => DemoScreen::Library,
            Some("edit") => DemoScreen::Edit,
            Some("new") => DemoScreen::New,
            Some("list") => DemoScreen::List,
            Some("favorites") => DemoScreen::Favorites,
            Some("empty") => DemoScreen::Empty,
            Some("session") => DemoScreen::Session,
            Some("authentication") => DemoScreen::Authentication,
            Some("unlock") => DemoScreen::Unlock,
            Some("loopback") => {
                let port: u16 = std::fs::read_to_string(data_dir.join("rfb-port"))?
                    .trim()
                    .parse()?;
                anyhow::ensure!(port != 0, "Invalid loopback fixture port.");
                DemoScreen::Loopback(port)
            }
            _ => bail!(
                "Choose a demo screen: library, edit, new, list, favorites, empty, session, authentication, or unlock."
            ),
        };
        let capture = match args.next() {
            None => false,
            Some(arg) if arg == "--capture" && cfg!(target_os = "windows") => true,
            Some(_) => bail!("Unexpected demo option."),
        };
        anyhow::ensure!(args.next().is_none(), "Unexpected demo option.");
        Ok(Some(Self {
            screen,
            data_dir,
            capture,
        }))
    }

    pub fn seed(&self, store: &Store) -> Result<()> {
        if matches!(self.screen, DemoScreen::Empty | DemoScreen::Loopback(_)) {
            return Ok(());
        }
        if store.get_credential("demo-office-account")?.is_none() {
            store.save_credential(&CredentialProfile {
                id: "demo-office-account".into(),
                name: "Office account".into(),
                username: Some("demo-user".into()),
                domain: Some("DEMO".into()),
                ..CredentialProfile::default()
            })?;
        }
        let known = store.list_hosts()?;
        for (id, name, address, protocol, port, os) in [
            (
                "demo-office",
                "office-laptop",
                "office-laptop.example",
                "rdp",
                3389,
                "windows",
            ),
            (
                "demo-studio",
                "Studio Desktop",
                "studio.example",
                "gamestream",
                47989,
                "unknown",
            ),
            (
                "demo-mac",
                "studio-mac",
                "studio-mac.example",
                "vnc",
                5900,
                "macos",
            ),
            (
                "demo-travel",
                "travel-mac",
                "travel-mac.example",
                "vnc",
                5900,
                "macos",
            ),
        ] {
            if known.iter().any(|host| host.id == id) {
                continue;
            }
            store.save_host(&HostProfile {
                id: id.into(),
                friendly_name: name.into(),
                address: address.into(),
                protocol: protocol.into(),
                port,
                os_hint: Some(os.into()),
                last_connected: (id == "demo-mac").then_some(1_788_000_000),
                credential_id: (id == "demo-office").then(|| "demo-office-account".to_owned()),
                ..HostProfile::default()
            })?;
        }
        let library = image::load_from_memory(DESKTOP_FIXTURE)?;
        for (id, left, top) in [
            ("demo-office", 323, 205),
            ("demo-mac", 749, 205),
            ("demo-travel", 1175, 205),
        ] {
            if !store.thumbnail_path(id).is_file() {
                let pixels = library.crop_imm(left, top, 400, 249).to_rgba8();
                store.save_thumbnail(id, pixels.as_raw(), pixels.width(), pixels.height())?;
            }
        }
        Ok(())
    }
}

const DESKTOP_FIXTURE: &[u8] = include_bytes!("../../../docs/images/library.png");

pub fn nearby_hosts() -> Vec<HostProfile> {
    [
        ("demo-nearby-one", "Nearby Mac Mini", "nearby-mini.example"),
        (
            "demo-nearby-two",
            "Nearby MacBook Pro",
            "nearby-notebook.example",
        ),
    ]
    .into_iter()
    .map(|(id, name, address)| HostProfile {
        id: id.into(),
        friendly_name: name.into(),
        address: address.into(),
        os_hint: Some("macos".into()),
        ..HostProfile::default()
    })
    .collect()
}

use remote_core::{
    driver::OptionsMismatch, ClientCommand, ConnectOptions, DecodedRect, ProtocolDriver,
    ProtocolKind, Rect, RectPayload, SessionEvent, SessionHandle, SessionState,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub struct DemoDriver {
    pub authentication: bool,
}

impl ProtocolDriver for DemoDriver {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Vnc
    }

    fn spawn(
        &self,
        id: String,
        options: ConnectOptions,
        events: mpsc::Sender<SessionEvent>,
    ) -> Result<SessionHandle, OptionsMismatch> {
        let handle_kind = self.kind();
        if options.kind() != handle_kind {
            return Err(OptionsMismatch {
                expected: handle_kind,
                actual: options.kind(),
            });
        }
        let cancel = CancellationToken::new();
        let cancelled = cancel.clone();
        let (commands, mut incoming) = mpsc::channel(8);
        let authentication = self.authentication;
        tokio::spawn(async move {
            if authentication {
                use remote_core::credentials::{CredentialKind, CredentialRequest};

                for event in [
                    SessionEvent::StateChanged(SessionState::Authenticating {
                        method: "Apple Remote Desktop".into(),
                    }),
                    SessionEvent::CredentialsRequired(CredentialRequest {
                        method: "Apple Remote Desktop".into(),
                        kind: CredentialKind::UsernameAndPassword,
                        attempt: 1,
                        error: None,
                        truncates_password: false,
                        username_hint: Some("demo-user".into()),
                    }),
                ] {
                    if events.send(event).await.is_err() {
                        return;
                    }
                }
            } else if let Ok(library) = image::load_from_memory(DESKTOP_FIXTURE) {
                let desktop = library.crop_imm(1175, 205, 400, 249).to_rgba8();
                let rect = Rect::new(0, 0, 400, 249);
                for event in [
                    SessionEvent::DesktopResize {
                        width: rect.width,
                        height: rect.height,
                    },
                    SessionEvent::StateChanged(SessionState::Connected),
                    SessionEvent::FramebufferUpdate {
                        rects: vec![DecodedRect {
                            rect,
                            payload: RectPayload::Rgba(desktop.into_raw()),
                        }],
                        damage: rect,
                    },
                ] {
                    if events.send(event).await.is_err() {
                        return;
                    }
                }
            }
            loop {
                tokio::select! {
                    _ = cancelled.cancelled() => break,
                    command = incoming.recv() => {
                        if matches!(command, None | Some(ClientCommand::Disconnect)) {
                            break;
                        }
                    }
                }
            }
        });
        Ok(SessionHandle {
            id,
            kind: handle_kind,
            commands,
            cancel,
        })
    }
}
