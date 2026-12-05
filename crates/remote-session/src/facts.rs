//! Presentation-independent state observed on a session's ordered event stream.

use std::{fmt, sync::Arc, time::Instant};

use remote_core::{ProtocolEvent, ProtocolKind, SessionEvent, SessionState};

#[derive(Debug, Clone)]
pub struct SessionFacts {
    pub state: SessionState,
    /// Dimensions reported by desktop drivers. Terminal sessions leave this unset.
    pub size: Option<(u16, u16)>,
    /// Boundary consent for commands, files and agent attachment.
    pub tools: bool,
    /// Boundary consent for pointer and keyboard input.
    pub control: Option<bool>,
    pub clipboard: Option<ClipboardRights>,
    pub remote_clipboard: Option<RemoteClipboard>,
    clipboard_sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClipboardRights {
    pub write: bool,
    pub read: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RemoteClipboard {
    pub text: Arc<str>,
    pub seq: u64,
    pub at: Instant,
}

impl fmt::Debug for RemoteClipboard {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RemoteClipboard")
            .field("seq", &self.seq)
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolConsent {
    Unchanged,
    Granted,
    Revoked,
}

impl Default for SessionFacts {
    fn default() -> Self {
        Self {
            state: SessionState::Idle,
            size: None,
            tools: false,
            control: None,
            clipboard: None,
            remote_clipboard: None,
            clipboard_sequence: 0,
        }
    }
}

impl SessionFacts {
    /// Observe a driver event before dispatching it to a consumer.
    pub fn observe(
        &mut self,
        kind: ProtocolKind,
        event: &SessionEvent,
        now: Instant,
    ) -> ToolConsent {
        let had_tools = self.tools;
        match event {
            SessionEvent::StateChanged(state) => {
                self.state.clone_from(state);
                if kind == ProtocolKind::Boundary
                    && matches!(
                        state,
                        SessionState::Connecting
                            | SessionState::Reconnecting { .. }
                            | SessionState::Disconnected { .. }
                    )
                {
                    self.control = None;
                    self.tools = false;
                    self.clipboard = None;
                    self.remote_clipboard = None;
                }
            }
            SessionEvent::DesktopResize { width, height } => self.size = Some((*width, *height)),
            SessionEvent::Protocol(ProtocolEvent::Boundary { control, tools }) => {
                self.control = Some(*control);
                self.tools = *tools;
            }
            SessionEvent::Protocol(ProtocolEvent::BoundaryClipboard { write, read }) => {
                self.clipboard = Some(ClipboardRights {
                    write: *write,
                    read: *read,
                });
                if !read {
                    self.remote_clipboard = None;
                }
            }
            SessionEvent::ClipboardText(text) if self.clipboard_readable(kind) => {
                self.clipboard_sequence = self.clipboard_sequence.saturating_add(1);
                self.remote_clipboard = Some(RemoteClipboard {
                    text: Arc::from(text.as_str()),
                    seq: self.clipboard_sequence,
                    at: now,
                });
            }
            _ => {}
        }
        match (had_tools, self.tools) {
            (false, true) => ToolConsent::Granted,
            (true, false) => ToolConsent::Revoked,
            _ => ToolConsent::Unchanged,
        }
    }

    pub fn clipboard_writable(&self, kind: ProtocolKind) -> bool {
        kind != ProtocolKind::Boundary || self.clipboard.is_some_and(|rights| rights.write)
    }

    pub fn clipboard_readable(&self, kind: ProtocolKind) -> bool {
        kind != ProtocolKind::Boundary || self.clipboard.is_some_and(|rights| rights.read)
    }
}
