//! Session startup and interaction through protocol contracts, shared by desktop shells.

#![forbid(unsafe_code)]

pub mod credentials;
pub mod facts;
pub mod target;

use std::sync::Arc;

use remote_core::driver::{OptionsMismatch, SessionGone};
use remote_core::{
    ClientCommand, ConnectOptions, ProtocolDriver, ProtocolKind, QualityPreset, SessionEvent,
    SessionHandle,
};
use tokio::sync::mpsc;

/// The drivers supplied by an application's composition root.
pub struct DriverRegistry {
    drivers: Vec<Arc<dyn ProtocolDriver>>,
}

impl DriverRegistry {
    pub fn new(drivers: impl IntoIterator<Item = Arc<dyn ProtocolDriver>>) -> Self {
        Self {
            drivers: drivers.into_iter().collect(),
        }
    }

    pub fn get(&self, kind: ProtocolKind) -> Option<&Arc<dyn ProtocolDriver>> {
        self.drivers.iter().find(|driver| driver.kind() == kind)
    }
}

/// Start the driver on the current Tokio runtime and give the caller its event stream.
pub fn start_session(
    driver: &dyn ProtocolDriver,
    id: String,
    options: ConnectOptions,
) -> Result<(SessionHandle, mpsc::Receiver<SessionEvent>), OptionsMismatch> {
    let (events, receiver) = mpsc::channel(256);
    let handle = driver.spawn(id, options, events)?;
    Ok((handle, receiver))
}

/// Stop requesting H.264 and ask the peer to replace any damage that was skipped.
pub async fn recover_vnc_framebuffer(handle: &SessionHandle) -> Result<(), SessionGone> {
    tokio::select! {
        biased;
        _ = handle.cancel.cancelled() => Err(SessionGone),
        result = async {
            handle.send(ClientCommand::SetQuality(QualityPreset::High)).await?;
            handle.send(ClientCommand::Refresh).await
        } => result,
    }
}
