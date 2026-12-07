//! Session startup and interaction through protocol contracts, shared by desktop shells.

#![forbid(unsafe_code)]

pub mod credentials;
pub mod facts;
pub mod target;

use std::{sync::Arc, time::Duration};

use remote_core::driver::{OptionsMismatch, SessionGone};
use remote_core::{
    ClientCommand, ConnectOptions, DecodedRect, ProtocolDriver, ProtocolKind, QualityPreset, Rect,
    SessionEvent, SessionHandle,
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
    // Keep interactive video latency bounded while absorbing short decoder stalls.
    let capacity = if driver.kind() == ProtocolKind::GameStream {
        12
    } else {
        256
    };
    let (events, receiver) = mpsc::channel(capacity);
    let handle = driver.spawn(id, options, events)?;
    Ok((handle, receiver))
}

/// Consume the updates that can join the picture the caller is assembling.
/// A control event ends the batch and is returned for ordered processing.
/// A fixed deadline bounds waiting for more updates. The count bounds all work.
pub async fn extend_frame_batch(
    events: &mut mpsc::Receiver<SessionEvent>,
    remaining: usize,
    wait: Duration,
    mut apply: impl FnMut(&[DecodedRect], Rect),
) -> Option<SessionEvent> {
    let deadline = tokio::time::Instant::now() + wait;
    for _ in 0..remaining {
        let event = match events.try_recv() {
            Ok(event) => event,
            Err(mpsc::error::TryRecvError::Empty) if tokio::time::Instant::now() < deadline => {
                match tokio::time::timeout_at(deadline, events.recv()).await {
                    Ok(Some(event)) => event,
                    _ => break,
                }
            }
            Err(_) => break,
        };
        match event {
            SessionEvent::FramebufferUpdate { rects, damage } => apply(&rects, damage),
            barrier => return Some(barrier),
        }
    }
    None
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
