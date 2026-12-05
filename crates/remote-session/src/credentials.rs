use std::mem;

use remote_core::{
    credentials::CredentialRequest, driver::TrySendFailed, ClientCommand, ProtocolKind,
    SessionHandle, SessionState,
};
use tokio::sync::mpsc::error::TrySendError;

pub fn is_auth_failure(reason: &str, symbol: Option<&str>) -> bool {
    let reason = reason.to_ascii_lowercase();
    let policy = [
        "ntlm-refused-by-policy",
        "legacy-tls-required",
        "legacy-tls-unavailable",
        "nla-refused",
        "would not accept network level authentication",
    ];
    !policy
        .iter()
        .any(|entry| symbol == Some(*entry) || reason.contains(entry))
        && ["cancel", "auth", "password", "credential"]
            .iter()
            .any(|word| reason.contains(word))
}

/// A manual retry after rejection should preserve the account while prompting
/// for a new desktop password. Proxy and SSH credentials have their own flows.
pub fn reprompt_after_failure(kind: ProtocolKind, state: &SessionState) -> bool {
    matches!(kind, ProtocolKind::Vnc | ProtocolKind::Rdp)
        && matches!(state, SessionState::Disconnected { reason, symbol, .. }
            if is_auth_failure(reason, symbol.as_deref()))
}

pub fn rdp_login_name(username: Option<String>, domain: Option<&str>) -> Option<String> {
    match (username.as_deref(), domain) {
        (Some(user), Some(domain))
            if !domain.is_empty() && !user.is_empty() && !user.contains(['\\', '@']) =>
        {
            Some(format!("{domain}\\{user}"))
        }
        _ => username,
    }
}

/// The request currently waiting for an answer from the user.
#[derive(Default)]
pub struct CredentialPrompt {
    pending: Option<CredentialRequest>,
}

impl CredentialPrompt {
    /// Apply a new request or its withdrawal from the protocol.
    pub fn set_request(&mut self, request: Option<CredentialRequest>) {
        self.pending = request;
    }

    pub fn pending(&self) -> Option<&CredentialRequest> {
        self.pending.as_ref()
    }

    /// Close the prompt when the answer is queued. A full command queue leaves
    /// the request and its answer available for another submission.
    pub fn submit(
        &mut self,
        handle: &SessionHandle,
        username: Option<String>,
        password: &mut String,
    ) -> Result<bool, TrySendFailed> {
        if self.pending.is_none() {
            return Ok(false);
        }
        let permit = handle.commands.try_reserve().map_err(|error| match error {
            TrySendError::Full(_) => TrySendFailed::Full,
            TrySendError::Closed(_) => TrySendFailed::Gone,
        })?;
        permit.send(ClientCommand::ProvideCredentials {
            username,
            password: mem::take(password),
            save: false,
        });
        self.pending = None;
        Ok(true)
    }
}
