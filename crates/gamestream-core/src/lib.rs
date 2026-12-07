//! Native Sunshine desktop session. The decoder and presenter live in the
//! desktop media crates. Only whole coded access units cross the event queue.
#![forbid(unsafe_code)]
mod audio;
mod http;
mod input;
mod media;
mod rtsp;
mod tls;
pub use http::{probe_host, HostInfo};

use anyhow::{ensure, Context, Result};
use http::{Endpoint, Pair};
use remote_core::{
    driver::OptionsMismatch,
    events::{PairingPin, ProtocolEvent},
    ClientCommand, ConnectOptions, ProtocolDriver, ProtocolKind, SessionEvent, SessionHandle,
    SessionState,
};
use starfire_core::pairing::crypto::random_bytes;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

/// Backend for the paired client identity, including its private key. The
/// desktop supplies the OS credential store. Operations run on a blocking worker.
pub trait PairingStore: Send + Sync + 'static {
    fn load(&self, account: &str) -> Result<Option<Zeroizing<String>>>;
    fn save(&self, account: &str, identity: &str) -> Result<()>;
}

#[derive(Debug)]
struct VideoNegotiationFailure(&'static str);

impl std::fmt::Display for VideoNegotiationFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for VideoNegotiationFailure {}

pub struct GameStreamDriver(Arc<dyn PairingStore>);
impl GameStreamDriver {
    pub fn new(store: Arc<dyn PairingStore>) -> Self {
        Self(store)
    }
}

impl ProtocolDriver for GameStreamDriver {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::GameStream
    }
    fn spawn(
        &self,
        id: String,
        options: ConnectOptions,
        events: mpsc::Sender<SessionEvent>,
    ) -> Result<SessionHandle, OptionsMismatch> {
        if options.kind() != self.kind() {
            return Err(OptionsMismatch {
                expected: self.kind(),
                actual: options.kind(),
            });
        }
        let (commands, mut rx) = mpsc::channel(128);
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let store = self.0.clone();
        tokio::spawn(async move {
            let mut options = options;
            let result = loop {
                let idr = Arc::new(AtomicBool::new(false));
                let (input_tx, input_rx) = mpsc::channel(128);
                let hevc_attempt = AtomicBool::new(false);
                let attempt = options.clone();
                let commands = async {
                    while let Some(cmd) = rx.recv().await {
                        match cmd {
                            ClientCommand::Disconnect => break,
                            ClientCommand::GameStreamFallbackToH264
                                if hevc_attempt.load(Ordering::Relaxed) =>
                            {
                                return true
                            }
                            ClientCommand::Refresh => idr.store(true, Ordering::Relaxed),
                            cmd @ (ClientCommand::Key { .. }
                            | ClientCommand::Pointer { .. }
                            | ClientCommand::SetViewOnly(_)
                            | ClientCommand::ReleaseAllKeys) => {
                                if let ClientCommand::SetViewOnly(locked) = cmd {
                                    options.view_only = locked;
                                }
                                if input_tx.send(cmd).await.is_err() {
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    false
                };
                tokio::select! {
                    _=stop.cancelled()=>break Ok(()),
                    _=events.closed()=>break Ok(()),
                    retry=commands=>if !retry {break Ok(())},
                    result=run(attempt,&events,idr.clone(),store.clone(),input_rx,&hevc_attempt)=>{
                        if !hevc_attempt.load(Ordering::Relaxed) ||
                            !result.as_ref().is_err_and(|e| e.is::<VideoNegotiationFailure>()) { break result; }
                    },
                }
                options.gamestream_hevc = false;
            };
            let reason = result
                .err()
                .map(|e| format!("{e:#}"))
                .unwrap_or_else(|| "Disconnected".into());
            let _ = events
                .send(SessionEvent::StateChanged(SessionState::Disconnected {
                    reason,
                    can_retry: false,
                    symbol: None,
                }))
                .await;
        });
        Ok(SessionHandle {
            id,
            kind: self.kind(),
            commands,
            cancel,
        })
    }
}

async fn run(
    options: ConnectOptions,
    events: &mpsc::Sender<SessionEvent>,
    idr: Arc<AtomicBool>,
    store: Arc<dyn PairingStore>,
    input: mpsc::Receiver<ClientCommand>,
    hevc_attempt: &AtomicBool,
) -> Result<()> {
    events
        .send(SessionEvent::StateChanged(SessionState::Connecting))
        .await?;
    let endpoint = Endpoint::new(&options.host, options.port)?;
    let info = endpoint.discover().await?;
    ensure!(info.codecs & 1 != 0, "Sunshine does not advertise H.264");
    events.send(SessionEvent::DesktopName(info.name)).await?;
    let account = endpoint.account();
    let loader = store.clone();
    let name = account.clone();
    let saved = tokio::task::spawn_blocking(move || loader.load(&name))
        .await?
        .context("Could not read the saved GameStream pairing")?;
    let pair = if let Some(raw) = saved {
        serde_json::from_str::<Pair>(&raw)?
    } else {
        let pin = loop {
            let n = u16::from_be_bytes(random_bytes()?);
            if n < 60000 {
                break Zeroizing::new(format!("{:04}", n % 10000));
            }
        };
        events
            .send(SessionEvent::StateChanged(SessionState::Authenticating {
                method: "Sunshine pairing".into(),
            }))
            .await?;
        events
            .send(SessionEvent::Protocol(ProtocolEvent::GameStreamPairingPin(
                PairingPin(pin.to_string()),
            )))
            .await?;
        let pair = endpoint.pair(info.https_port, &pin).await?;
        let raw = Zeroizing::new(serde_json::to_string(&pair)?);
        tokio::task::spawn_blocking(move || store.save(&account, &raw))
            .await?
            .context("Sunshine accepted the PIN, but DeskVNC could not save the pairing")?;
        pair
    };
    events
        .send(SessionEvent::StateChanged(SessionState::Negotiating))
        .await?;
    let remote_core::options::ProtocolOptions::GameStream(mode) = options.protocol else {
        anyhow::bail!("Expected GameStream options");
    };
    let size = mode.dimensions();
    let hevc = options.gamestream_hevc && info.codecs & 0x100 != 0;
    let (port, key, key_id) = endpoint.launch(info.https_port, &pair, size).await?;
    hevc_attempt.store(hevc, Ordering::Relaxed);
    media::play(
        media::address(&options.host, port).await?,
        media::Session {
            key,
            key_id,
            hevc,
            size,
            view_only: options.view_only,
            audio_output: options.gamestream_audio_output,
        },
        events,
        idr,
        input,
    )
    .await
}
