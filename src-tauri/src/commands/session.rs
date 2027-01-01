//! Session commands: connect, event forwarding, input, lifecycle.
//!
//! Data paths (PRD/01 §3, §5):
//! - Framebuffer updates and cursor shapes go to the webview **binary** over
//!   the `tauri::ipc::Channel` captured at connect time
//!   (`InvokeResponseBody::Raw`, framing in `crate::framing` /
//!   `src-tauri/FRAME_FORMAT.md`). They go straight through: a credit scheme
//!   tried here in 0.26.0 held frames until the webview acknowledged one and
//!   asked the server for a repaint on overflow, which fed the starvation it
//!   reacted to. Staleness is bounded in the renderer instead, where the work
//!   happens and where shedding cannot ask the server for more.
//! - Everything else goes as small JSON via
//!   `emit_to(window_label, "session://event", …)`.
//! - Input comes back as a raw binary body (`send_input`).
//!
//! SECURITY INVARIANT: stored credentials are loaded in Rust (on a blocking
//! thread) while building `ConnectOptions`, they NEVER pass through JS.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::mpsc;
use vnc_core::{
    ClientCommand, ConnectOptions, ProtocolEvent, ProtocolKind, ProtocolOptions, QualityPreset,
    RdpEvent, SessionEvent, SessionState,
};

use crate::state::{
    AppState, ExistingWindow, MachineKey, PendingCredentialSave, SessionEntry, SessionFacts,
    UsedCredential,
};
use crate::windows::validate_session_id;
use crate::{framing, windows};

/// App-wide session lifecycle broadcast (`emit`, every window), so the Library
/// can track which machines are connected without owning any session window.
///
/// Flat payloads on a `type` discriminator:
/// `{ type: "started", sessionId, profileId, address, port }`,
/// `{ type: "state", sessionId, state }` (`state` is only the kebab-case tag),
/// `{ type: "ended", sessionId }`,
/// `{ type: "host-adopted", sessionId, profileId, address, port }` (an ad-hoc
/// session just gained a host profile, see [`adopt_session_host`]; the Library
/// re-reads its host list on it).
pub const SESSIONS_EVENT: &str = "sessions://event";
/// The shell asking the library webview to open a machine the way a click
/// does. Sent by the agent plane's opener, see `commands::agent`. The webview
/// answers by calling `open_session_window` itself, which is what lets the
/// session land in a tab: the tab strip and the tab-or-window preference both
/// live in that webview, and the shell can build neither.
pub const AGENT_OPEN_EVENT: &str = "library://agent-open";

/// App-wide per-session stats broadcast (`emit`, 1 Hz per connected session):
/// `{ sessionId, profileId, address, port, stats }`, top-level keys camelCase,
/// `stats` a full snake_case `SessionStats`.
pub const SESSIONS_STATS_EVENT: &str = "sessions://stats";

/// Map a profile's `quality_pref` string (PRD/03 §5 schema) onto the core
/// preset. Unknown values fall back to Auto.
fn parse_quality(pref: &str) -> QualityPreset {
    match pref {
        "high" => QualityPreset::High,
        "medium" => QualityPreset::Medium,
        "low" => QualityPreset::Low,
        "bw" | "black-and-white" => QualityPreset::BlackAndWhite,
        _ => QualityPreset::Auto,
    }
}

/// Convert a non-framebuffer session event to its JSON payload
/// (`session://event`). Returns `None` for events that travel on the binary
/// channel instead. Server-derived strings (desktop name, clipboard, error
/// text) are forwarded verbatim as JSON string values; the UI must render
/// them as text only, never HTML.
fn event_json(session_id: &str, event: &SessionEvent) -> Option<serde_json::Value> {
    use serde_json::json;
    let mut value = match event {
        SessionEvent::StateChanged(s) => json!({ "type": "state-changed", "state": s }),
        SessionEvent::DesktopResize { width, height } => {
            json!({ "type": "desktop-resize", "width": width, "height": height })
        }
        SessionEvent::DesktopName(name) => json!({ "type": "desktop-name", "name": name }),
        SessionEvent::ScreenLayout { screens } => json!({
            "type": "screen-layout",
            // `flags` stays behind: the RFB spec assigns it no meaning yet.
            "screens": screens.iter().map(|s| json!({
                "id": s.id, "x": s.x, "y": s.y, "width": s.width, "height": s.height,
            })).collect::<Vec<_>>(),
        }),
        SessionEvent::CursorPosition { x, y } => {
            json!({ "type": "cursor-position", "x": x, "y": y })
        }
        SessionEvent::ClipboardText(text) => json!({ "type": "clipboard-text", "text": text }),
        SessionEvent::ClipboardNotify { formats } => {
            json!({ "type": "clipboard-notify", "formats": formats })
        }
        SessionEvent::Bell => json!({ "type": "bell" }),
        SessionEvent::CertificatePrompt {
            fingerprint,
            subject,
            is_change,
            scheme,
            certificate,
            previous,
        } => json!({
            "type": "certificate-prompt",
            "fingerprint": fingerprint,
            "subject": subject,
            "isChange": is_change,
            // `{ thumbprint, sha256 }` of the whole certificate, or null for a
            // bare key. Shown beside the pin so it can be matched against
            // what Windows shows; never pinned.
            "certificate": certificate,
            // Plumbing, not copy: the UI never shows this, it just hands it
            // back to `trust_certificate` so the pin lands under the right key.
            "scheme": scheme,
            // For a changed key, the fingerprint trusted before, in the same
            // colon form as `fingerprint`; null on first use (issue #111).
            "previous": previous,
        }),
        SessionEvent::CredentialsRequired(req) => {
            json!({ "type": "credentials-required", "request": req })
        }
        SessionEvent::Stats(stats) => json!({ "type": "stats", "stats": stats }),
        SessionEvent::Error(message) => json!({ "type": "error", "message": message }),
        // Binary channel traffic, not JSON.
        SessionEvent::FramebufferUpdate { .. } | SessionEvent::CursorUpdate(_) => return None,
        // The samples go to the audio device, never to the webview: a JSON
        // array of PCM is the audio equivalent of shipping a whole
        // framebuffer across IPC. What the UI is told is the FORMAT, and it
        // is told once per change rather than once per packet, which needs
        // state this function does not have; `forward_events` does it.
        SessionEvent::Audio(_) => return None,
        // Addressed to the agent that issued the intent, not to the webview.
        // The person at this window issued nothing and has nothing to do about
        // it, and the agent plane reads the driver's event stream directly, so
        // turning a refusal into a toast would be news for the wrong reader
        // (PRDAgentPlug/00 R28). Dropped HERE and only here: the driver already
        // answered, which is the requirement.
        //
        // A served answer is dropped here for the same reason and one more of
        // its own: it carries what a remote machine printed, and remote output
        // is data, never instruction (AGENT_BRIEF D6). Turning it into a toast
        // would put a remote machine's bytes in our own UI for a person who
        // asked for none of it (PRDAgentPlug/00 R51b).
        SessionEvent::AgentRefused(_) | SessionEvent::AgentServed(_) => return None,
        SessionEvent::Protocol(ProtocolEvent::Rdp(event)) => rdp_event_json(event)?,
        SessionEvent::Protocol(ProtocolEvent::Boundary { control, tools }) => {
            json!({ "type": "boundary-control", "control": control, "tools": tools })
        }
        SessionEvent::Protocol(ProtocolEvent::BoundaryClipboard { write, read }) => {
            json!({ "type": "boundary-clipboard", "write": write, "read": read })
        }
        SessionEvent::Protocol(ProtocolEvent::BoundaryRoute { direct, addr }) => {
            json!({
                "type": "boundary-route",
                "route": if *direct { "direct" } else { "relay" },
                "addr": addr.map(|a| a.to_string()),
            })
        }
        SessionEvent::Protocol(ProtocolEvent::BoundaryInput { trouble }) => {
            json!({ "type": "boundary-input", "trouble": trouble })
        }
        SessionEvent::Protocol(ProtocolEvent::BoundaryDisplays { displays, shown }) => {
            displays_json(displays, *shown)
        }
        SessionEvent::Protocol(ProtocolEvent::BoundaryDesktop { secure }) => {
            json!({ "type": "boundary-desktop", "secure": secure })
        }
        SessionEvent::Protocol(ProtocolEvent::BoundarySound {
            available,
            allowed,
            on,
        }) => {
            json!({ "type": "boundary-sound", "available": available, "allowed": allowed, "on": on })
        }
        // Terminal bytes never become JSON. They go out on the binary channel
        // (`framing::encode_pty`) for the same reason framebuffer rectangles
        // do: base64 in a JSON envelope costs a third more bytes plus escaping
        // plus a `Value` allocation per chunk, and a fast-scrolling build log
        // makes that the bottleneck. `forward_events` routes them.
        SessionEvent::Protocol(ProtocolEvent::Ssh(
            remote_core::events::SshEvent::Output(_)
            | remote_core::events::SshEvent::ResetTerminal(_),
        )) => return None,
        SessionEvent::Protocol(ProtocolEvent::Ssh(event)) => ssh_event_json(event.clone())?,
        SessionEvent::Protocol(ProtocolEvent::MacSession(event)) => mac_session_event_json(event)?,
        // A protocol this build's `remote-core` knows about and this match
        // does not. Dropped rather than guessed at, and the compiler makes
        // adding one a decision here rather than a silent omission.
        SessionEvent::Protocol(_) => return None,
    };
    if let serde_json::Value::Object(map) = &mut value {
        map.insert("sessionId".into(), json!(session_id));
    }
    Some(value)
}

/// Flatten one `RdpEvent` into the JSON the webview sees.
///
/// The field names on the Rust side are `remote-core`'s and this function
/// does not reshape them; it renames two for the wire (`username` becomes
/// `user`, `session_id` becomes `remoteSessionId`) and adds nothing. Every
/// string in here is SERVER SUPPLIED, so the UI renders it as text and never
/// as HTML, exactly as it already does for `desktop-name`.
///
/// The ERRINFO table is not restated here or in TypeScript: `rdp-pdu` owns
/// it, the driver has already turned the code into a symbol and a sentence,
/// and this passes all three through so a bug report can carry the raw value.
/// The SSH news that is small enough, and rare enough, to be JSON.
///
/// Only the metadata: which multiplexer got attached, whether it resumed real
/// work, and the occasional notice. The byte streams are handled above.
fn ssh_event_json(event: remote_core::events::SshEvent) -> Option<serde_json::Value> {
    use remote_core::events::SshEvent;
    Some(match event {
        SshEvent::Attached {
            multiplexer,
            resumed,
        } => serde_json::json!({
            "type": "ssh-attached",
            // `null` for a plain login shell, either by choice or because the
            // host had no multiplexer. The UI tells those apart by the notice
            // that accompanies the second case.
            "multiplexer": multiplexer.map(|m| serde_json::to_value(m).ok()).unwrap_or(None),
            // True only when the attach found a session already running, which
            // is the case where the user's work survived a drop.
            "resumed": resumed,
        }),
        SshEvent::Notice(message) => {
            serde_json::json!({ "type": "ssh-notice", "message": message })
        }
        // Handled on the binary channel by the caller.
        SshEvent::Output(_) | SshEvent::ResetTerminal(_) => return None,
        // A variant a newer `remote-core` added. Dropped rather than guessed
        // at, the same rule the outer match follows.
        _ => return None,
    })
}

/// A Mac with someone at its screen, before the session starts. The user
/// name is the Mac's account name for the person there: SERVER SUPPLIED, so
/// the UI renders it as text only.
fn mac_session_event_json(
    event: &remote_core::events::MacSessionEvent,
) -> Option<serde_json::Value> {
    use remote_core::events::MacSessionEvent;
    use serde_json::json;
    Some(match event {
        MacSessionEvent::Choose {
            console_user,
            can_share,
            can_separate,
        } => json!({
            "type": "mac-session-choice",
            "consoleUser": console_user,
            "canShare": can_share,
            "canSeparate": can_separate,
        }),
        MacSessionEvent::Waiting { console_user } => {
            json!({ "type": "mac-session-waiting", "consoleUser": console_user })
        }
        MacSessionEvent::Granted => json!({ "type": "mac-session-granted" }),
        // A variant a newer `remote-core` added: dropped, as above.
        _ => return None,
    })
}

fn rdp_event_json(event: &RdpEvent) -> Option<serde_json::Value> {
    use serde_json::json;
    Some(match event {
        RdpEvent::LogonInfo {
            domain,
            username,
            session_id,
        } => json!({
            "type": "logon-info",
            "domain": domain,
            "user": username,
            "remoteSessionId": session_id,
        }),
        RdpEvent::LogonError {
            notification_type,
            notification_data,
            message,
        } => json!({
            "type": "logon-error",
            "notificationType": notification_type,
            "notificationData": notification_data,
            "message": message,
        }),
        RdpEvent::ErrorInfo {
            code,
            symbol,
            message,
        } => json!({
            "type": "error-info",
            "code": code,
            "symbol": symbol,
            "message": message,
        }),
        RdpEvent::Redirected { target, session_id } => json!({
            // Plumbing for the connecting overlay only: the driver performs
            // the redirect itself, the UI just stops naming the old host.
            "type": "redirect",
            "target": target,
            "remoteSessionId": session_id,
        }),
        // Deliberately payloadless: the cookie is a bearer secret and the
        // UI's only legitimate interest is "a fast reconnect is possible now".
        RdpEvent::AutoReconnectArmed => json!({ "type": "auto-reconnect-armed" }),
        RdpEvent::LicenseWarning { message } => {
            json!({ "type": "license-warning", "message": message })
        }
        // A variant added to `remote-core` since this was written. Ignored
        // rather than half rendered; the UI ignores unknown `type` values for
        // the same reason.
        _ => return None,
    })
}

/// Everything the event-forwarding task needs to settle a "remember this
/// password" intent once (and only once) the server has accepted it.
struct CredentialSaveCtx {
    store: Arc<vnc_store::Store>,
    credentials: Arc<vnc_store::CredentialStore>,
    pending: Arc<Mutex<HashMap<String, PendingCredentialSave>>>,
    /// Outstanding prompts, so a late-subscribing window can recover one.
    prompts: Arc<Mutex<HashMap<String, vnc_core::CredentialRequest>>>,
    /// What each session signed in with, see `AppState::used_credentials`.
    used: Arc<Mutex<HashMap<String, UsedCredential>>>,
}

/// The server accepted what this session typed at its prompt.
fn mark_used_proven(used: &Mutex<HashMap<String, UsedCredential>>, session_id: &str) {
    if let Some(entry) = used.lock().get_mut(session_id) {
        entry.proven = true;
    }
}

/// An attempt ended without the server accepting what was typed for it, so
/// that credential is forgotten. One already accepted earlier in the session
/// stays: the session did sign in with it.
fn drop_unproven_used(used: &Mutex<HashMap<String, UsedCredential>>, session_id: &str) {
    let mut used = used.lock();
    if used.get(session_id).is_some_and(|u| !u.proven) {
        used.remove(session_id);
    }
}

/// Write a proven credential to the keychain and flip the profile's
/// `has_password` flag.
///
/// Only ever called once the server has accepted the password (see
/// [`authentication_proves_the_credential`] and [`PendingCredentialSave`]). Keychain
/// and SQLite IO are synchronous, hence `spawn_blocking`.
fn persist_credentials(
    ctx: &CredentialSaveCtx,
    profile_id: String,
    pending: PendingCredentialSave,
) {
    let store = ctx.store.clone();
    let credentials = ctx.credentials.clone();
    tauri::async_runtime::spawn_blocking(move || {
        write_credentials(&store, &credentials, &profile_id, &pending);
    });
}

/// The blocking half of [`persist_credentials`]. Split out so the adopt-a-host
/// path can write the profile and its credential on one blocking thread,
/// in that order.
fn write_credentials(
    store: &vnc_store::Store,
    credentials: &vnc_store::CredentialStore,
    profile_id: &str,
    pending: &PendingCredentialSave,
) {
    // Merge rather than replace: a host may already have an SSH
    // passphrase stored alongside its VNC password.
    let existing = match credentials.load(profile_id) {
        Ok(existing) => existing,
        Err(e) => {
            tracing::warn!("could not read existing credentials before save: {e}");
            None
        }
    };
    let merged = pending.merge_into(existing);
    match credentials.save(profile_id, &merged) {
        Ok(()) => {}
        // The store kept it and told the windows, which ask for the master
        // password; the unlock writes it and sets the key icon.
        Err(vnc_store::Error::Locked) => {
            tracing::info!(profile = %profile_id, "credentials wait for the credential file to be unlocked");
            return;
        }
        Err(e) => {
            tracing::warn!(profile = %profile_id, "failed to save credentials: {e}");
            return;
        }
    }
    // Mirror the flag the library uses to draw the key icon. A failure
    // here is cosmetic, the secret itself is already stored.
    match store.get_host(profile_id) {
        Ok(Some(profile)) => {
            // A host that signed in with a saved credential and was then
            // given something else at the prompt keeps what it was given:
            // it is unlinked, or the saved credential would be written over
            // the typed one again on the next connect. The saved credential
            // itself is left alone, because other hosts may still be right
            // with it (issue #98).
            let named = profile
                .credential_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .and_then(|id| store.get_credential(id).ok().flatten());
            let unlink = unlink_after_typed_save(&profile, named.as_ref());
            if unlink {
                tracing::info!(profile = %profile_id, "a typed credential replaces the saved one this host used");
            }
            if !profile.has_password || unlink {
                let unlink_id = unlink.then_some(profile.credential_id.as_deref()).flatten();
                if let Err(e) = store.mark_typed_credential_saved(profile_id, unlink_id) {
                    tracing::warn!(profile = %profile_id, "failed to set has_password: {e}");
                }
            }
        }
        Ok(None) => {
            tracing::warn!(profile = %profile_id, "profile vanished before has_password update")
        }
        Err(e) => tracing::warn!(profile = %profile_id, "could not load profile: {e}"),
    }
    tracing::info!(profile = %profile_id, "saved credentials after a successful connect");
}

/// Whether a proven save typed at a prompt has to unlink the host from the
/// saved credential it named (`credential`, `None` when the id names nothing).
/// A credential kept in DeskVNC, or an id that names nothing, is unlinked:
/// the save is what the person typed for this host, and the link would hide
/// it.
///
/// A credential kept in a password manager is not unlinked. The typed login
/// is saved as the host's own, but the vault item is still what the person
/// chose for this host, so it is used again on the next connect for as long
/// as the host names that credential. Picking another is the host editor's
/// job, where the person can see it change.
fn unlink_after_typed_save(
    profile: &vnc_store::HostProfile,
    credential: Option<&vnc_store::CredentialProfile>,
) -> bool {
    profile
        .credential_id
        .as_deref()
        .is_some_and(|id| !id.is_empty())
        && !credential.is_some_and(|c| c.vault.is_some())
}

/// Where a proven credential belongs.
///
/// Split out of [`settle_pending_credentials`] so the rule can be tested
/// without a running app, in particular the one that is easy to break: a
/// session that asked for nothing must reach [`CredentialHome::Nowhere`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum CredentialHome {
    /// Do nothing. Either nothing was asked for (a plain quick connect must
    /// leave no trace in the library at all) or the session is already gone,
    /// in which case there is no endpoint left to attribute the secret to.
    Nowhere,
    /// The session's saved host profile.
    Profile(String),
    /// An ad-hoc session that asked to be remembered. Credentials are keyed by
    /// host id, so its endpoint has to become a host profile first.
    AdoptEndpoint { address: String, port: u16 },
}

fn credential_home(save_requested: bool, session: Option<&SessionEntry>) -> CredentialHome {
    let Some(entry) = session.filter(|_| save_requested) else {
        return CredentialHome::Nowhere;
    };
    match &entry.profile_id {
        Some(profile_id) => CredentialHome::Profile(profile_id.clone()),
        None => CredentialHome::AdoptEndpoint {
            address: entry.address.clone(),
            port: entry.port,
        },
    }
}

fn record_saved_connection(
    facts: &Mutex<SessionFacts>,
    store: &vnc_store::Store,
    host_id: &str,
) -> vnc_store::Result<bool> {
    let mut facts = facts.lock();
    if facts.saved_connection_counted {
        return Ok(false);
    }
    store.touch_connected(host_id)?;
    facts.saved_connection_counted = true;
    Ok(true)
}

/// Turn an ad-hoc session into a saved host so its remembered password has
/// somewhere to live, then store the password against it.
///
/// Everything after the profile write is deliberately in the same blocking
/// closure: the credential must not be written under an id the hosts table
/// does not have yet, and the Library must not be told about a host before it
/// can read it back.
#[allow(clippy::too_many_arguments)] // internal plumbing fan-out, not an API
fn adopt_session_host(
    app: &AppHandle,
    ctx: &CredentialSaveCtx,
    sessions: &Arc<Mutex<HashMap<String, SessionEntry>>>,
    facts: Arc<Mutex<SessionFacts>>,
    session_id: &str,
    protocol: ProtocolKind,
    address: String,
    port: u16,
    pending: PendingCredentialSave,
) {
    let app = app.clone();
    let store = ctx.store.clone();
    let credentials = ctx.credentials.clone();
    let sessions = sessions.clone();
    let session_id = session_id.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        // The session's own protocol, not a default: quick connecting to
        // `rdp://box`, ticking remember and getting a saved host that says
        // VNC would be a bug, and the profile would then dial the wrong
        // protocol for ever after.
        let profile = match store.adopt_endpoint_for(protocol, &address, port) {
            Ok(profile) => profile,
            Err(e) => {
                tracing::warn!(session = %session_id, "could not save a host for this session: {e}");
                return;
            }
        };
        // From here this is a saved-host session: thumbnail claiming, cert
        // trust and a later credential change all read `profile_id`, and all
        // of them should now behave as they would for a host the user had
        // added by hand.
        if let Some(entry) = sessions.lock().get_mut(&session_id) {
            entry.profile_id = Some(profile.id.clone());
        }
        // The connection this host was born from is live, so the tile would
        // otherwise claim the machine has never been connected to.
        if let Err(e) = record_saved_connection(&facts, &store, &profile.id) {
            tracing::warn!(profile = %profile.id, "failed to record the connection: {e}");
        }
        write_credentials(&store, &credentials, &profile.id, &pending);
        tracing::info!(
            session = %session_id, profile = %profile.id,
            "saved a host profile for an ad-hoc session that remembered its password"
        );
        // The Library owns no session window, so this broadcast is the only
        // way the new host appears without the user reopening the window.
        let _ = app.emit(
            SESSIONS_EVENT,
            serde_json::json!({
                "type": "host-adopted",
                "sessionId": session_id,
                "profileId": profile.id,
                "address": profile.address,
                "port": profile.port,
                "protocol": profile.protocol,
            }),
        );
    });
}

/// What a stored credential blob gives the driver for one protocol.
///
/// Split out of `connect_session` so the choice of fields can be tested
/// without a keychain or a window. `configured_domain` is the RDP profile's
/// own domain setting, `None` for every other protocol.
fn stored_credentials_for(
    kind: ProtocolKind,
    stored: vnc_store::StoredCredentials,
    configured_domain: Option<String>,
    vnc_password_only: bool,
) -> vnc_core::Credentials {
    match kind {
        ProtocolKind::Rdp => vnc_core::Credentials {
            username: stored.rdp_user,
            password: stored.rdp_password,
            // The profile's configured domain wins over the stored one: the
            // blob is where a domain typed at a prompt lands, the setting is
            // where the user deliberately put one.
            domain: configured_domain
                .filter(|d| !d.is_empty())
                .or(stored.rdp_domain),
        },
        // SSH has no logon domain. The username is the remote account; an
        // empty one means "the same user as here", which the driver resolves,
        // so it is left empty rather than guessed at here.
        ProtocolKind::Ssh => vnc_core::Credentials {
            username: stored.ssh_user,
            // The account password, not the key passphrase: those unlock
            // different things and conflating them would offer a passphrase
            // as a password.
            password: stored.ssh_password,
            domain: None,
        },
        // VeNCrypt user/pass wins when present; the plain VNC password is the
        // fallback (vnc-core picks what the negotiated security type needs).
        // The user name is the one the host editor saves for Apple Screen
        // Sharing too, so a Mac with both stored connects without a prompt,
        // and one with only the name gets a prompt with the name filled in.
        // RFB has no logon domain.
        //
        // A host set to "VNC password only" takes the plain VNC password
        // first: one saved earlier under Apple auth would otherwise win over
        // the password typed after switching, and connect with the wrong one.
        _ if vnc_password_only => vnc_core::Credentials {
            username: None,
            password: stored.vnc_password.or(stored.vencrypt_pass),
            domain: None,
        },
        _ => vnc_core::Credentials {
            username: stored.vencrypt_user,
            password: stored.vencrypt_pass.or(stored.vnc_password),
            domain: None,
        },
    }
}

/// Whether reaching `Connected` is proof that the credential was accepted.
///
/// For VNC it always is: every RFB security type either authenticates or
/// fails the handshake. For RDP it is only true when CredSSP ran. With NLA
/// off the credentials go out in the Client Info PDU and Windows evaluates
/// them inside the session, so the connection completes whether the password
/// was right or wrong, and writing it to the keychain there would store a
/// password nothing has ever accepted (PRDRDP/00 R14). Such a session settles
/// later, on the server's own logon notification, or not at all.
///
/// The method strings are `remote-core`'s stable identifiers, `nla-ntlm`,
/// `nla-kerberos` and `tls` (PRDRDP/00 R12), so the test is a prefix rather
/// than a list this file has to keep in step with phase 3.
fn connected_proves_the_credential(protocol: ProtocolKind, auth_method: Option<&str>) -> bool {
    match protocol {
        ProtocolKind::Rdp => auth_method.is_some_and(|m| m.starts_with("nla")),
        _ => true,
    }
}

/// Whether this state change is the point at which the server has accepted
/// the credential, so a "remember" request can be written.
///
/// `Connected` follows [`connected_proves_the_credential`]. `Negotiating`
/// proves it for VNC only: RFB sends it straight after a security result of
/// OK, and before ServerInit, so a session that authenticated and then died
/// (an SSH tunnel dropping under it is the case from issue #9) used to throw
/// away a password the server had just accepted. RDP is deliberately left on
/// `Connected` and the logon notification. Its `Negotiating` also follows a
/// fallback from failed network level authentication to plain TLS, which
/// proves nothing about the password.
fn authentication_proves_the_credential(
    protocol: ProtocolKind,
    state: &SessionState,
    auth_method: Option<&str>,
) -> bool {
    match state {
        SessionState::Connected => connected_proves_the_credential(protocol, auth_method),
        SessionState::Negotiating => protocol == ProtocolKind::Vnc,
        _ => false,
    }
}

/// Write whatever this session asked to remember, now that something has
/// proved it. Called from at most one place per session.
fn persist_now(
    app: &AppHandle,
    ctx: &CredentialSaveCtx,
    sessions: &Arc<Mutex<HashMap<String, SessionEntry>>>,
    session_id: &str,
) {
    // Whatever was typed is now proven, remembered or not, so the session
    // can be saved as a host with it later.
    mark_used_proven(&ctx.used, session_id);
    let pending = ctx.pending.lock().remove(session_id);
    let (home, protocol, facts) = {
        let sessions = sessions.lock();
        let entry = sessions.get(session_id);
        (
            credential_home(pending.is_some(), entry),
            entry.map(SessionEntry::protocol).unwrap_or_default(),
            entry.map(|entry| entry.facts.clone()),
        )
    };
    match (home, pending) {
        (CredentialHome::Profile(profile_id), Some(pending)) => {
            persist_credentials(ctx, profile_id, pending)
        }
        (CredentialHome::AdoptEndpoint { address, port }, Some(pending)) => {
            if let Some(facts) = facts {
                adopt_session_host(
                    app, ctx, sessions, facts, session_id, protocol, address, port, pending,
                );
            }
        }
        // Nothing asked for, or nothing left to attribute it to.
        _ => {}
    }
}

/// React to a state change for the pending-credential lifecycle.
///
/// Only a state that proves the credential persists anything, see
/// [`authentication_proves_the_credential`]; every terminal state drops the
/// intent without touching the keychain.
fn settle_pending_credentials(
    app: &AppHandle,
    ctx: &CredentialSaveCtx,
    sessions: &Arc<Mutex<HashMap<String, SessionEntry>>>,
    session_id: &str,
    state: &SessionState,
    auth_method: Option<&str>,
) {
    match state {
        SessionState::Connected | SessionState::Negotiating => {
            let protocol = sessions
                .lock()
                .get(session_id)
                .map(SessionEntry::protocol)
                .unwrap_or_default();
            if authentication_proves_the_credential(protocol, state, auth_method) {
                persist_now(app, ctx, sessions, session_id);
            } else if matches!(state, SessionState::Connected) {
                // Held, not dropped: the logon notification may still arrive
                // and prove it. The event stream closing drops it unwritten.
                tracing::debug!(
                    session = %session_id,
                    "connected without network level authentication, waiting for a logon before saving"
                );
            }
        }
        SessionState::Disconnected { .. } => {
            // Never persist a password the server did not accept. Anything
            // still pending here was never proved.
            drop_unproven_used(&ctx.used, session_id);
            let dropped = ctx.pending.lock().remove(session_id).is_some();
            if dropped {
                tracing::debug!(session = %session_id, "dropped unsaved credentials (disconnected)");
            }
        }
        _ => {}
    }
}

/// The machine a session is talking to, carried on every [`SESSIONS_EVENT`] /
/// [`SESSIONS_STATS_EVENT`] broadcast so the Library can map a session onto a
/// tile (profile id, or address:port for an ad-hoc connect) without a lookup.
struct SessionEndpoint {
    profile_id: Option<String>,
    address: String,
    port: u16,
    protocol: ProtocolKind,
}

/// The kebab-case tag of a `SessionState`, exactly as serde spells it in the
/// per-window `state-changed` event, extracted from the serialized form so
/// the two can never drift apart.
fn state_tag(state: &SessionState) -> Option<String> {
    let value = serde_json::to_value(state).ok()?;
    Some(value.get("state")?.as_str()?.to_string())
}

/// Forward a session's events until its event stream ends, then clean up the
/// registry entry and tell the UI the session is over.
#[allow(clippy::too_many_arguments)] // internal plumbing fan-out, not an API
/// A Boundary computer's displays as the window reads them.
fn displays_json(displays: &[remote_core::HostDisplay], shown: u32) -> serde_json::Value {
    serde_json::json!({
        "type": "boundary-displays",
        "shown": shown,
        "displays": displays.iter().map(|d| serde_json::json!({
            "id": d.id,
            "name": d.name,
            "x": d.x,
            "y": d.y,
            "width": d.width,
            "height": d.height,
            "primary": d.primary,
        })).collect::<Vec<_>>(),
    })
}

/// Keep what a Boundary computer said about its displays, and say whether
/// another one is shown than before.
fn note_displays(
    facts: &mut crate::state::SessionFacts,
    displays: &[remote_core::HostDisplay],
    shown: u32,
) -> bool {
    // Taken back while the link is down. Which one was shown is kept, so the
    // first list after it still tells whether the picture is of another.
    if displays.is_empty() {
        facts.displays = None;
        return false;
    }
    facts.displays = Some(displays_json(displays, shown));
    facts
        .display
        .replace(shown)
        .is_some_and(|before| before != shown)
}

fn forward_events(
    app: AppHandle,
    sessions: Arc<Mutex<HashMap<String, SessionEntry>>>,
    creds_ctx: CredentialSaveCtx,
    session_id: String,
    window_label: String,
    endpoint: SessionEndpoint,
    mut rx: mpsc::Receiver<SessionEvent>,
    channel: Channel<InvokeResponseBody>,
    delivered: Arc<std::sync::atomic::AtomicU64>,
) {
    tauri::async_runtime::spawn(async move {
        // Framebuffer bytes sent to the webview, against `delivered`, and
        // whether frames are being held back because it stopped taking them.
        let mut sent: u64 = 0;
        let mut holding = false;
        // Two facts this task remembers across events, because the pure
        // `event_json` cannot: how the session authenticated (which decides
        // whether reaching `Connected` proved the password) and the audio
        // format last announced (so a format event is emitted on change
        // rather than once per 20 ms packet).
        let mut auth_method: Option<String> = None;
        let mut audio_format: Option<(u32, u8)> = None;
        loop {
            let Some(event) = rx.recv().await else {
                // The session task has ended and dropped its sender.
                break;
            };
            if let SessionEvent::StateChanged(SessionState::Authenticating { method }) = &event {
                auth_method = Some(method.clone());
            }
            // Two facts the shell used to forward and forget. The agent plane
            // has no window to hold them for it, and it needs both: it refuses
            // an intent against a limb that is not connected, and it bounds
            // every coordinate against the framebuffer size. See
            // `crate::state::SessionFacts`.
            match &event {
                SessionEvent::StateChanged(state) => {
                    if let Some(entry) = sessions.lock().get(&session_id) {
                        entry.facts.lock().state = state.clone();
                    }
                }
                SessionEvent::Protocol(ProtocolEvent::Rdp(RdpEvent::Redirected { .. })) => {
                    if let Some(entry) = sessions.lock().get(&session_id) {
                        entry.facts.lock().redirected = true;
                    }
                }
                // The person at a Boundary computer allowing, or taking back,
                // commands and files. That is the consent an agent needs to be
                // on the session at all, so taking it back also takes the
                // wheel from any agent already attached.
                SessionEvent::Protocol(ProtocolEvent::Boundary { control, tools }) => {
                    let was = sessions.lock().get(&session_id).map(|entry| {
                        let mut facts = entry.facts.lock();
                        facts.control = Some(*control);
                        std::mem::replace(&mut facts.tools, *tools)
                    });
                    let revoked = (was == Some(true) && !*tools)
                        .then(|| app.try_state::<AppState>())
                        .flatten()
                        .and_then(|state| state.agent.revoke_consent(&session_id));
                    if let Some(event) = revoked {
                        let _ = app.emit(crate::agent::AGENT_EVENT, event);
                        tracing::info!(session = %session_id, "the person at a Boundary computer took back commands and files, so its agent was stopped");
                    }
                    // And allowing them again lets the agents already
                    // attached carry on, rather than leaving them refused
                    // for a consent that has been given back.
                    let restored = (was == Some(false) && *tools)
                        .then(|| app.try_state::<AppState>())
                        .flatten()
                        .and_then(|state| state.agent.restore_consent(&session_id));
                    if let Some(event) = restored {
                        let _ = app.emit(crate::agent::AGENT_EVENT, event);
                    }
                }
                // Why a Boundary computer's desktop is not taking this
                // helper's input, or `None` once it is again. Kept for the
                // agent plane, which refuses input with this reason.
                SessionEvent::Protocol(ProtocolEvent::BoundaryInput { trouble }) => {
                    if let Some(entry) = sessions.lock().get(&session_id) {
                        entry.facts.lock().input_trouble = trouble.clone();
                    }
                }
                // What a Boundary computer lets this helper do with its
                // clipboard. Kept for the agent plane, which offers
                // clipboard.read and clipboard.write on the limb only while
                // these say so, and refuses them otherwise.
                SessionEvent::Protocol(ProtocolEvent::BoundaryClipboard { write, read }) => {
                    if let Some(entry) = sessions.lock().get(&session_id) {
                        entry.facts.lock().clipboard = Some(crate::state::ClipboardRights {
                            write: *write,
                            read: *read,
                        });
                    }
                }
                SessionEvent::ClipboardText(text) => {
                    if let Some(entry) = sessions.lock().get(&session_id) {
                        let mut facts = entry.facts.lock();
                        let seq = facts.remote_clipboard.as_ref().map_or(1, |c| c.seq + 1);
                        facts.remote_clipboard = Some(crate::state::RemoteClipboard {
                            text: text.clone(),
                            seq,
                            at: std::time::Instant::now(),
                        });
                    }
                }
                SessionEvent::DesktopResize { width, height } => {
                    if let Some(entry) = sessions.lock().get(&session_id) {
                        entry.facts.lock().size = Some((*width, *height));
                    }
                    // A resize bumps the geometry generation, which is what
                    // fences an agent's in flight coordinate against a screen
                    // that changed under it (PRDAgentPlug/00 R10). A human
                    // corrects a misplaced click in 50 ms without noticing; an
                    // agent does not, because it is waiting for a result.
                    if let Some(state) = app.try_state::<AppState>() {
                        state.agent.note_resize(&session_id, *width, *height);
                    }
                }
                // Another display of the computer is shown. Two of the same
                // size send no resize, and a coordinate read off the one
                // before is as wrong on this one as after a resize.
                SessionEvent::Protocol(ProtocolEvent::BoundaryDisplays { displays, shown }) => {
                    let size = sessions.lock().get(&session_id).and_then(|entry| {
                        let mut facts = entry.facts.lock();
                        note_displays(&mut facts, displays, *shown)
                            .then_some(facts.size)
                            .flatten()
                    });
                    if let (Some((width, height)), Some(state)) =
                        (size, app.try_state::<AppState>())
                    {
                        state.agent.note_resize(&session_id, width, height);
                    }
                }
                // A driver's answer to an agent intent. This pump is the only
                // reader of the session's event stream, and the party waiting
                // for the answer is an `AttachedLimb` in the agent's own
                // process on the far side of the socket, so without this arm
                // the command really runs and the answer is dropped here:
                // `dvv_run` would report a timeout for work that succeeded.
                //
                // `event_json` returns `None` for both variants and that stays
                // right (`00 R50c`): they are addressed to the plane, not to
                // the person watching the window, and a served answer carries
                // a remote machine's own bytes.
                SessionEvent::AgentServed(_) | SessionEvent::AgentRefused(_) => {
                    crate::agent::server::note_agent_event(&session_id, &event);
                }
                _ => {}
            }
            if let SessionEvent::StateChanged(state) = &event {
                settle_pending_credentials(
                    &app,
                    &creds_ctx,
                    &sessions,
                    &session_id,
                    state,
                    auth_method.as_deref(),
                );
                // Any state transition means the handshake moved on, so an
                // outstanding prompt is no longer answerable.
                if !matches!(state, SessionState::Authenticating { .. }) {
                    creds_ctx.prompts.lock().remove(&session_id);
                }
                // Forget the button mask `send_input` sheds motion against.
                //
                // A reconnect keeps this registry entry but builds the
                // backend's input state from scratch, and input queued while
                // the session was down is discarded, so the cached mask can
                // outlive the only thing that made it true. A real press whose
                // mask happened to match it would then look like pure motion
                // and be dropped under backpressure. `-1` is no mask at all,
                // so the next pointer event is state changing whatever it
                // carries.
                if let Some(entry) = sessions.lock().get(&session_id) {
                    entry
                        .last_pointer_mask
                        .store(-1, std::sync::atomic::Ordering::Relaxed);
                }
                // App-wide mirror for the Library's connected-machine tracking
                //, only the tag; anyone who needs the full state owns the
                // session window and hears `session://event`.
                if let Some(tag) = state_tag(state) {
                    let _ = app.emit(
                        SESSIONS_EVENT,
                        serde_json::json!({
                            "type": "state",
                            "sessionId": session_id,
                            "state": tag,
                        }),
                    );
                }
            }
            // Bandwidth broadcast for the Library's tile overlays, in
            // addition to the per-window stats event below.
            if let SessionEvent::Stats(stats) = &event {
                let _ = app.emit(
                    SESSIONS_STATS_EVENT,
                    serde_json::json!({
                        "sessionId": session_id,
                        "profileId": endpoint.profile_id,
                        "address": endpoint.address,
                        "port": endpoint.port,
                        "protocol": endpoint.protocol,
                        "stats": stats,
                    }),
                );
            }
            // A non-NLA RDP session cannot prove its password by connecting,
            // so the server's own logon notification is what settles it.
            if let SessionEvent::Protocol(ProtocolEvent::Rdp(RdpEvent::LogonInfo { .. })) = &event {
                persist_now(&app, &creds_ctx, &sessions, &session_id);
            }
            // The samples never become JSON; the format does, once, and again
            // only if the server changes it.
            if let SessionEvent::Audio(packet) = &event {
                let now = (packet.sample_rate, packet.channels);
                if audio_format != Some(now) {
                    audio_format = Some(now);
                    let _ = app.emit_to(
                        &window_label,
                        "session://event",
                        serde_json::json!({
                            "sessionId": session_id,
                            "type": "audio-format",
                            "sampleRate": packet.sample_rate,
                            "channels": packet.channels,
                        }),
                    );
                }
            }
            // Record the question so a window that subscribed late can still
            // ask for it (see AppState::pending_prompts).
            if let SessionEvent::CredentialsRequired(req) = &event {
                creds_ctx
                    .prompts
                    .lock()
                    .insert(session_id.clone(), req.clone());
            }
            match event {
                SessionEvent::FramebufferUpdate { rects, damage } => {
                    // JPEG tiles become pixels here, once, for both consumers
                    // below. See `framing::decode_jpeg_rects` for the numbers.
                    let rects = framing::decode_jpeg_rects(rects);
                    // The agent plane is the SECOND consumer of this stream and
                    // it must stay second: the webview's frame is what a person
                    // is looking at, so it goes first and is never delayed by
                    // anything an agent asked for (PRDAgentPlug/03 §2.1). With
                    // no mirror attached this is a lock and a length check.
                    if let Some(state) = app.try_state::<AppState>() {
                        state.agent.feed(&session_id, &rects);
                    }
                    // Fed above from EVERY update, before the flow control
                    // below can merge or prune anything: what an agent
                    // perceives must not depend on how busy the person's
                    // webview happens to be.
                    //
                    // Sent straight through, deliberately.
                    //
                    // This used to go through a credit scheme: hold at most a
                    // couple of frames until the webview acknowledged one, and
                    // accumulate whatever arrived while waiting. Measured
                    // against a real server pushing 13 MB/s it was much worse
                    // than the queue it replaced. The webview only has to be
                    // slightly slower than the server for the accumulator to
                    // fill, and on overflow it asked the server for a full
                    // screen repaint, which is a BIGGER frame, which starved
                    // the credit again. That loop ran every few seconds and
                    // pinned the session at 13 MB/s and 68 percent duty cycle
                    // while the picture sat still.
                    //
                    // The lesson is that the place to shed work is the place
                    // that does the work. The renderer bounds its own queue and
                    // prunes rects a later rect repaints, which cannot feed
                    // back into the protocol and so cannot storm. Flow control
                    // here, at a hop that can ask the server for more data, was
                    // the mistake.
                    //
                    // With one exception: a webview that has stopped taking
                    // frames altogether. Tauri keeps every frame it has not
                    // fetched yet, in memory, with no limit, so a page that is
                    // hung, suspended or gone made the app grow for as long as
                    // the session ran. Two days of that ended in an abort on a
                    // 1.5 GB allocation. Being slower than the server never
                    // comes near this limit, because the page fetches every
                    // frame as it arrives whatever its renderer then does with
                    // it, so the storm described above cannot come back.
                    let waiting =
                        sent.saturating_sub(delivered.load(std::sync::atomic::Ordering::Relaxed));
                    if waiting > MAX_UNDELIVERED {
                        if !holding {
                            holding = true;
                            tracing::warn!(session = %session_id, waiting, "the window stopped taking frames, so they are held back");
                        }
                        continue;
                    }
                    if holding && waiting <= MAX_UNDELIVERED / 2 {
                        holding = false;
                        tracing::info!(session = %session_id, "the window is taking frames again");
                        // The frames that were held back are gone, so ask for
                        // the whole screen once rather than leave it stale.
                        if let Some(state) = app.try_state::<AppState>() {
                            let _ = send_command(&state, &session_id, ClientCommand::Refresh).await;
                        }
                    }
                    let bytes = framing::encode_frame(&rects, &damage);
                    let len = bytes.len();
                    sent += len as u64;
                    if let Err(e) = channel.send(InvokeResponseBody::Raw(bytes)) {
                        tracing::warn!(session = %session_id, "frame channel send failed: {e}");
                    } else if protocol_trace_enabled() {
                        tracing::info!(bytes = len, "frame -> webview");
                    }
                }
                SessionEvent::CursorUpdate(shape) => {
                    // Binary too (msg_type 2), cursor pixels are RGBA blobs.
                    let bytes = framing::encode_cursor(&shape);
                    if let Err(e) = channel.send(InvokeResponseBody::Raw(bytes)) {
                        tracing::warn!(session = %session_id, "cursor channel send failed: {e}");
                    }
                }
                // Terminal bytes take the same binary path as pixels
                // (msg_type 3), and for the same reason: base64 in a JSON
                // envelope costs a third more bytes plus escaping plus a
                // `Value` allocation per chunk, which a fast-scrolling build
                // log turns into the bottleneck. The session has already
                // coalesced these, so one message is a batch of PTY reads.
                SessionEvent::Protocol(ProtocolEvent::Ssh(
                    remote_core::events::SshEvent::Output(data),
                )) => {
                    let bytes = framing::encode_pty(framing::PTY_STREAM_OUTPUT, &data);
                    if let Err(e) = channel.send(InvokeResponseBody::Raw(bytes)) {
                        tracing::warn!(session = %session_id, "pty channel send failed: {e}");
                    }
                }
                // The mode reset travels on its own stream id, not as output.
                // These bytes are the app's correction for a dead session
                // (see `ssh_core::modes`), not something the server said, so a
                // UI that logs or replays output must be able to tell them
                // apart. Without them, a link cut while tmux had mouse
                // reporting on leaves the terminal spraying escape sequences
                // at the prompt on every mouse move.
                SessionEvent::Protocol(ProtocolEvent::Ssh(
                    remote_core::events::SshEvent::ResetTerminal(data),
                )) => {
                    let bytes = framing::encode_pty(framing::PTY_STREAM_RESET, &data);
                    if let Err(e) = channel.send(InvokeResponseBody::Raw(bytes)) {
                        tracing::warn!(session = %session_id, "pty reset send failed: {e}");
                    }
                }
                other => {
                    if let Some(payload) = event_json(&session_id, &other) {
                        let _ = app.emit_to(&window_label, "session://event", payload);
                    }
                }
            }
        }
        // No more input can be queued for this session, so its ordering gate
        // goes with it; a call numbered for a dead session is admitted and
        // then fails on the missing channel, which is the right answer.
        input_orders().lock().remove(&session_id);

        // Event stream closed: the session task has fully ended. Any
        // credential the user asked to remember but that never reached
        // `Connected` dies here, unwritten.
        creds_ctx.pending.lock().remove(&session_id);
        // And what it signed in with goes too: it was only ever kept for
        // saving this session as a host while it ran.
        creds_ctx.used.lock().remove(&session_id);
        let entry = sessions.lock().remove(&session_id);
        // An attachment must not outlive the session it attached to: the id
        // would otherwise still read as agent driven in a pane, and a later
        // session that happened to reuse it would inherit somebody else's
        // revocation.
        if let Some(state) = app.try_state::<AppState>() {
            state.agent.forget(&session_id);
            let _ = app.emit(
                crate::agent::AGENT_EVENT,
                serde_json::json!({ "type": "detached", "sessionId": session_id }),
            );
        }
        let duration_s = entry.map(|e| e.started_at.elapsed().as_secs()).unwrap_or(0);
        let _ = app.emit_to(
            &window_label,
            "session://event",
            serde_json::json!({
                "sessionId": session_id,
                "type": "ended",
                "durationS": duration_s,
            }),
        );
        let _ = app.emit(
            SESSIONS_EVENT,
            serde_json::json!({ "type": "ended", "sessionId": session_id }),
        );
        tracing::info!(session = %session_id, duration_s, "session ended");
    });
}

/// What [`connect_session`] did. `Started` is the normal case; the two
/// ssh-host-key variants happen before any session is spawned, for a profile
/// whose `ssh_tunnel` is enabled and for a direct SSH session on first
/// contact. `gateway` says which: the machine you asked for, or the SSH
/// server standing in front of it. The two need different words, because
/// trusting a gateway is not trusting the machine behind it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum SessionConnectOutcome {
    /// The session task is running; connect progress arrives as events.
    Started { session_id: String },
    /// First contact with an SSH host key. Show the fingerprint and, if the
    /// user accepts, call `connect_session` again with `acceptSshHostKey`
    /// set to it.
    SshHostKeyPrompt {
        host: String,
        port: u16,
        key_type: String,
        fingerprint: String,
        /// The key belongs to a tunnel gateway rather than to the machine
        /// this session is for.
        gateway: bool,
    },
    /// A pinned key changed. **Hard stop**, deliberately not acceptable from
    /// the UI (PRD/08 §4, PRD/10 §4.3).
    SshHostKeyChanged {
        host: String,
        port: u16,
        expected: String,
        actual: String,
        gateway: bool,
    },
}

/// The gateway a password manager login goes through on this connect, when a
/// machine other than the one dialed decides where `options.host` lands:
///
/// * an SSH tunnel's gateway, which opens the onward connection itself, and
///   for VNC lets VeNCrypt Plain send the login in clear inside the tunnel;
/// * any RD Gateway. One with no account of its own is offered the login
///   itself; one with its own account or an access token still decides where
///   the inner session lands, so the login could reach a machine the item
///   never named. Both kinds need an approval that names the gateway.
///
/// A connect through both is refused rather than approved for one of them:
/// nothing would show the person the whole route.
fn vault_via(
    options: &ConnectOptions,
    tunnel: Option<&crate::tunnel::SshTunnelSettings>,
) -> Result<Option<vnc_store::Via>, String> {
    let tunnel = tunnel.map(|t| vnc_store::Via::new(t.gateway_host(&options.host), t.port));
    let rd_gateway = options
        .rdp_options()
        .and_then(|r| r.gateway.as_ref())
        .filter(|g| !g.host.trim().is_empty())
        .map(|g| vnc_store::Via::new(g.host.trim(), g.effective_port()));
    match (tunnel, rd_gateway) {
        (Some(_), Some(_)) => Err(format!(
            "{}: a password manager login is not sent through both an SSH tunnel and an RD Gateway; give the gateway an account of its own, or type the password",
            super::providers::LINK_ERROR
        )),
        (tunnel, rd_gateway) => Ok(tunnel.or(rd_gateway)),
    }
}

/// Resolve which protocol this connect is for, from the explicit argument,
/// then the profile, then VNC.
///
/// A value this build does not know is a hard error, never a fallback.
/// Falling back to VNC would send an RFB handshake at an endpoint the user
/// configured for something else, which is the same class of mistake the cert
/// pin loop already refuses to make.
pub(crate) fn resolve_protocol(
    explicit: Option<&str>,
    profile: Option<&vnc_store::HostProfile>,
) -> Result<ProtocolKind, String> {
    match explicit.or(profile.map(|p| p.protocol.as_str())) {
        None => Ok(ProtocolKind::Vnc),
        Some(raw) => ProtocolKind::parse(raw).ok_or_else(|| {
            format!(
                "This computer was saved with a connection type this version of the app \
                 does not support ({raw}). It was probably added by a newer version."
            )
        }),
    }
}

/// The viewport in physical pixels: what the webview measured, or the window.
///
/// Zero in either axis means nothing useful was measured, which is what a
/// window that has not been laid out reports, so it is treated as absent
/// rather than passed on as a desktop no pixels wide.
fn viewport(
    window: &tauri::WebviewWindow,
    width: Option<u16>,
    height: Option<u16>,
) -> Option<(u16, u16)> {
    let measured = match (width, height) {
        (Some(w), Some(h)) => Some((w, h)),
        _ => window.inner_size().ok().map(|s| {
            (
                u16::try_from(s.width).unwrap_or(u16::MAX),
                u16::try_from(s.height).unwrap_or(u16::MAX),
            )
        }),
    };
    measured.filter(|(w, h)| *w > 0 && *h > 0)
}

/// The credentials a connect starts with, from the host's keychain blob.
///
/// `with_password` false is a retry that asked to be prompted. The password
/// is left out so the driver asks for one, but the user name (and the RDP
/// domain) still come from the store: throwing them away with the password
/// is what made the Reconnect after a rejected password reopen the dialog
/// blank (issue #9).
fn credentials_from_store(
    kind: ProtocolKind,
    stored: vnc_store::StoredCredentials,
    configured_domain: Option<String>,
    with_password: bool,
    vnc_password_only: bool,
) -> vnc_core::Credentials {
    let mut creds = stored_credentials_for(kind, stored, configured_domain, vnc_password_only);
    if !with_password {
        creds.password = None;
    }
    creds
}

/// Put the user name last typed for this machine into a connect that is
/// going to prompt anyway.
///
/// Only when no password is about to be sent: then the driver is certain to
/// ask, and the name is nothing more than the prefill of that dialog. Beside
/// a stored password it would be a credential pair nobody ever typed, and
/// for RDP sending one is a bad logon against somebody's account. Only for
/// the two graphical protocols; an SSH session resolves its account its own
/// way and is left as it was.
fn prefill_typed_username(
    kind: ProtocolKind,
    creds: &mut vnc_core::Credentials,
    typed: Option<String>,
) {
    if !matches!(kind, ProtocolKind::Vnc | ProtocolKind::Rdp) || creds.password.is_some() {
        return;
    }
    if let Some(name) = typed.filter(|n| !n.trim().is_empty()) {
        creds.username = Some(name);
    }
}

/// Connect to a remote desktop.
///
/// `on_event` is the binary channel that will receive framebuffer/cursor
/// data; control events go to the *invoking window* via `session://event`,
/// so this should be called from the window that renders the session
/// (the `session-<id>` window created by [`open_session_window`]).
///
/// `session_id` may be pre-generated by the UI (so the session window can be
/// opened first and connect from inside); if omitted a fresh uuid is used.
/// Returns a [`SessionConnectOutcome`]; the session id is in `Started`.
///
/// `ignore_stored_credentials` leaves the stored password out of this
/// attempt, so the handshake raises an interactive prompt instead; the stored
/// user name still prefills it. The Reconnect button
/// sets it after an authentication failure: replaying a password the server has
/// already rejected only reproduces the failure (and, on some servers, walks
/// the account towards a lockout).
///
/// For a profile with an enabled `ssh_tunnel`, the SSH gateway is dialled
/// here, before the session spawns, so host-key and auth problems surface as
/// a returned outcome (or error) rather than as an opaque mid-handshake
/// failure. `accept_ssh_host_key` answers a previous `SshHostKeyPrompt`.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // the invoke surface is the contract
pub async fn connect_session(
    app: AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    profile_id: Option<String>,
    address: String,
    port: u16,
    session_id: Option<String>,
    // Which protocol to speak, for an ad-hoc connect that has no profile to
    // read it from (quick connect typed `rdp://box`). Absent means "ask the
    // profile, then VNC", so a webview build that predates this argument
    // still invokes successfully. A plain comment, not a doc comment: rustc
    // allows no doc comment on a function parameter.
    protocol: Option<String>,
    ignore_stored_credentials: Option<bool>,
    accept_ssh_host_key: Option<String>,
    // The viewport in physical pixels, so an RDP session can ask for a desktop
    // that fits it instead of the specification's 1024 by 768. The webview
    // measures this because it knows where the canvas actually is; the window
    // is the fallback for a caller that did not, and is close enough because
    // the session view is full bleed. Absent from both leaves the size to the
    // profile, which is what a fixed resolution wants anyway.
    viewport_width: Option<u16>,
    viewport_height: Option<u16>,
    // The webview's devicePixelRatio, physical pixels to the CSS pixel. The
    // viewport above is in physical pixels, so on a Retina Mac an RDP desktop
    // of that size needs a scale of 200 percent beside it or Windows draws
    // everything at half size (issue #60). The window's own scale factor is
    // the fallback for a webview that did not send it.
    device_pixel_ratio: Option<f64>,
    on_event: Channel<InvokeResponseBody>,
) -> Result<SessionConnectOutcome, String> {
    let id = match session_id {
        Some(id) => {
            validate_session_id(&id)?;
            id
        }
        None => uuid::Uuid::new_v4().to_string(),
    };
    // Reconnecting reuses the same session id, the window label is derived
    // from it, so a stale incarnation has to be reaped first. Rejecting
    // outright is what made the Reconnect button fail with "session already
    // exists" whenever it was pressed before the previous session had finished
    // unwinding, which is essentially always: the UI shows the terminal state
    // the moment it asks for the disconnect.
    reap_existing_session(&state, &id).await?;

    // The profile is read once, up front, because the protocol comes out of
    // it and the protocol decides the shape of everything below.
    let profile = match &profile_id {
        Some(pid) => {
            let store = state.store.clone();
            let lookup = pid.clone();
            super::blocking(move || store.get_host(&lookup)).await?
        }
        None => None,
    };
    // Stored secrets follow the saved host's address, never the caller's:
    // see `saved_host_for_dial`. From here `profile_id` is the id of a host
    // that matches what is dialled, or nothing, so the credential lookup,
    // the SSH key credential and the tunnel below all read a checked id.
    let profile = saved_host_for_dial(profile, &address, port)?;
    let profile_id = profile.as_ref().map(|p| p.id.clone());
    let kind = resolve_protocol(protocol.as_deref(), profile.as_ref())?;
    let driver = state
        .protocols
        .get(kind)
        .ok_or_else(|| format!("this build cannot speak {kind}"))?
        .clone();

    let mut options = match kind {
        ProtocolKind::Rdp => ConnectOptions::rdp(address, port),
        ProtocolKind::Ssh => ConnectOptions::ssh(address, port),
        // The port rides along: the driver puts it after the address, which
        // is how a computer found on a port other than 5940 is reached.
        // Zero, the default for a machine ID, adds nothing.
        ProtocolKind::Boundary => ConnectOptions {
            port,
            ..ConnectOptions::boundary(address)
        },
        _ => ConnectOptions::vnc(address, port),
    };

    // Trust-on-first-use pins.
    //
    // `trust_certificate` writes to the (host, port, scheme)-keyed `cert_pins`
    // table, so that is where they must be read from. Reading only
    // `profile.cert_pin`, a column nothing ever writes, meant "Trust this
    // computer" was stored correctly and then never looked up, so the prompt
    // returned on every connect. Keyed by endpoint, this also works for an
    // ad-hoc session, which has no profile to carry a pin at all.
    //
    // ALL schemes are loaded, not just one: which security type the server
    // will negotiate is unknown until the handshake runs, and each path
    // verifies against its own key. Handing a TLS pin to the RA2 path (or the
    // reverse) would compare unrelated fingerprints and hard stop on a server
    // that changed nothing.
    {
        let store = state.store.clone();
        let host = options.host.clone();
        let port = options.port;
        if let Ok(rows) = super::blocking(move || store.list_cert_pins(&host, port)).await {
            options.cert_pins = pins_from_rows(rows);
        }
    }

    // The profile's tunnel blob. It is read now, because a password manager
    // item is checked against the tunnel's gateway as well as the host, but
    // the tunnel is dialled after credentials are loaded, so a host-key
    // prompt is the LAST possible early return: nothing below spawns until
    // the tunnel (when there is one) is up.
    let mut ssh_tunnel_raw: Option<String> = None;

    // Common settings every protocol reads the same way.
    if let Some(profile) = &profile {
        options.quality = parse_quality(&profile.quality_pref);
        options.view_only = profile.view_only;
        ssh_tunnel_raw = profile.ssh_tunnel.clone();
    }
    let tunnel = ssh_tunnel_raw
        .as_deref()
        .map(crate::tunnel::SshTunnelSettings::parse)
        .transpose()?
        .flatten()
        .filter(|s| s.enabled);

    // The protocol specific half.
    match kind {
        ProtocolKind::Boundary => {}
        ProtocolKind::Ssh => {
            // Same rule as RDP below: a blob that will not parse FAILS the
            // connect rather than falling back to defaults. Silently
            // substituting them would turn a deliberate "attach to this named
            // tmux session" into "start a fresh shell", which loses the user's
            // work in exactly the situation the setting exists to protect.
            let settings = vnc_store::SshSettings::parse(
                profile.as_ref().and_then(|p| p.ssh_settings.as_deref()),
            )
            .map_err(|e| format!("This computer's terminal settings could not be read: {e}"))?
            .unwrap_or_default();
            *options.ssh_mut() = settings.options;
            // A saved SSH key credential brings its key file with it.
            if let Some(profile) = &profile {
                match vnc_store::linked_credential(&state.store, profile) {
                    Ok(Some(cred)) => cred.apply_ssh_options(options.ssh_mut()),
                    Ok(None) => {}
                    Err(e) => tracing::warn!("could not read the saved credential: {e}"),
                }
            }
        }
        ProtocolKind::Rdp => {
            // A blob that will not parse FAILS the connect. Substituting
            // defaults would turn a deliberate "network level authentication
            // required" into whatever this build happens to default to.
            let settings = vnc_store::RdpSettings::parse(
                profile.as_ref().and_then(|p| p.rdp_settings.as_deref()),
            )
            .map_err(|e| format!("This computer's Remote Desktop settings could not be read: {e}"))?
            .unwrap_or_default();
            let mut rdp = settings.options;
            // The host's "Share my clipboard" box. It lives on the settings
            // envelope rather than in `RdpOptions`, so it is carried across
            // here or it is never read at all.
            rdp.redirect_clipboard = settings.clipboard;
            // The name for SNI, the certificate pin and (from phase 3) the
            // Kerberos service name is the address the user configured, never
            // the socket we end up dialling: an SSH tunnel hands back a
            // loopback endpoint, and two tunnelled servers would then collide
            // on one pin key.
            rdp.server_name.get_or_insert_with(|| options.host.clone());
            rdp.window_size = viewport(&window, viewport_width, viewport_height);
            rdp.local_scale = device_pixel_ratio
                .or_else(|| window.scale_factor().ok())
                .and_then(remote_core::RdpOptions::scale_for_pixel_ratio);
            // Client access licences from an RD licence server live beside the
            // rest of this installation's data, never with the host profile:
            // a licence belongs to this device (issue #25).
            rdp.license_dir = app
                .path()
                .app_data_dir()
                .ok()
                .map(|dir| dir.join("rdp-licences"));
            *options.rdp_mut() = rdp;
        }
        _ => {
            let vnc = options.vnc_mut();
            vnc.security_pref = profile.as_ref().and_then(|p| p.security_pref.clone());
            // On a Mac with someone at its screen: ask, share their screen,
            // or a separate session. A connect with no profile asks.
            vnc.mac_session = remote_core::MacSessionChoice::parse(
                profile.as_ref().and_then(|p| p.mac_session.as_deref()),
            );
            // Auto lossless refresh (PRD/09 §3.2): after motion stops, repaint
            // the regions that were JPEG-compressed at full quality. Global
            // preference, on a metered link the user may prefer to keep the
            // saved bandwidth.
            vnc.lossless_refresh = state
                .store
                .get_setting("lossless_refresh")
                .ok()
                .flatten()
                .map(|v| v != "false")
                .unwrap_or(true);
        }
    }

    // Stored credentials, loaded in Rust on a blocking thread (keychain IO is
    // synchronous); never routed through the webview.
    //
    // When the caller asked to be prompted, the stored PASSWORD is left out:
    // a driver only prompts for a secret it does not already have, so leaving
    // it in place is exactly what would suppress the dialog. The user name
    // stays, so the prompt that follows is prefilled rather than blank
    // (issue #9).
    if let Some(pid) = &profile_id {
        let with_password = ignore_stored_credentials != Some(true);
        if !with_password {
            tracing::info!(profile = %pid, "ignoring the stored password for this attempt");
        }
        // A host whose saved credential is kept in a password manager signs
        // in with that item (`vnc_store::linked_vault_item`). It is fetched
        // now, in Rust, and laid over what DeskVNC holds for this host, so an
        // SSH key passphrase or an RD Gateway password saved here still
        // applies.
        //
        // The vault is not read when the caller asked to be prompted: that
        // request means "not the saved password", and the vault's is the
        // saved password of such a host. The host still names the credential,
        // though. What DeskVNC holds for it is some other account (the one
        // the host saved for itself before), and that must not come back as
        // the user name and domain the prompt opens with. So an empty sign in
        // is laid over it, which drops those the same way a fetched item does.
        //
        // The item is checked against the address and port this connect
        // dials (`options.host`, `options.port`), never the profile's or a
        // name the server reports. A connect an agent started never shows a
        // person a dialog or an unlock window.
        //
        // Through a gateway that decides where that address lands (the SSH
        // tunnel's, or an RD Gateway offered the login itself), the gateway
        // is part of the check: the item's URIs no longer sign in on their
        // own, and the person approves the item for this host through this
        // gateway, in a dialog that names it.
        let linked = match &profile {
            Some(profile) => {
                if with_password {
                    // Not `?` here: a refused route only matters to a host
                    // that signs in from a vault, which `linked_credentials`
                    // decides first.
                    let via = vault_via(&options, tunnel.as_ref());
                    let asker = if super::providers::agent_connect(
                        &app,
                        &id,
                        profile_id.as_deref(),
                        &options.host,
                        options.port,
                    ) {
                        super::providers::Asker::Agent
                    } else {
                        super::providers::Asker::Person {
                            window_label: window.label().to_string(),
                        }
                    };
                    match super::providers::linked_credentials(
                        &app,
                        &asker,
                        profile,
                        kind,
                        &options.host,
                        options.port,
                        via,
                    )
                    .await?
                    {
                        Some((stored, gate)) => {
                            // Every automatic reconnect asks the vault again.
                            options.credential_gate = Some(gate);
                            Some(stored)
                        }
                        None => None,
                    }
                } else if super::providers::link_in_effect(&app, profile).await? {
                    Some(vnc_store::StoredCredentials::default())
                } else {
                    None
                }
            }
            None => None,
        };
        let credentials = state.credentials.clone();
        let store = state.store.clone();
        let lookup = pid.clone();
        // The host's own entry, with the saved credential it names (if any)
        // written over it, so a change to a shared password reaches every
        // host that uses it (issue #98).
        let loaded = super::blocking(move || {
            vnc_store::resolve_host_credentials(&store, &credentials, &lookup)
        })
        .await;
        let loaded = match (loaded, linked) {
            (Ok(stored), Some(linked)) => {
                // Only what the vault item has no slot for is kept; see
                // `without_sign_in`.
                let base = stored.map(|saved| super::providers::without_sign_in(saved, kind));
                Ok(Some(vnc_store::overlay_credentials(base, &linked)))
            }
            (Err(e), Some(linked)) => {
                tracing::warn!("could not load stored credentials beside the linked item: {e}");
                Ok(Some(linked))
            }
            (loaded, None) => loaded,
        };
        match loaded {
            Ok(Some(stored)) => {
                // The profile's configured domain wins over the stored one:
                // the blob is where a domain typed at a prompt lands, the
                // setting is where the user deliberately put one.
                let configured_domain = options
                    .rdp_options()
                    .and_then(|r| r.domain.clone())
                    .filter(|d| !d.is_empty());
                let vnc_password_only =
                    profile.as_ref().and_then(|p| p.security_pref.as_deref()) == Some("vncauth");
                // An RD Gateway with an account of its own takes its password
                // from the same blob. It is never in the profile, which is
                // stored in clear, and like the computer's it is left out when
                // the caller asked to be prompted.
                if let remote_core::ProtocolOptions::Rdp(rdp) = &mut options.protocol {
                    if let Some(gateway) = rdp.gateway.as_mut() {
                        if gateway.separate_credentials && with_password {
                            gateway.password = stored.rdg_password.clone();
                        }
                    }
                }
                options.credentials = credentials_from_store(
                    kind,
                    stored,
                    configured_domain,
                    with_password,
                    vnc_password_only,
                );
            }
            Ok(None) => {}
            // A locked/unavailable keychain shouldn't kill the connect, // the session will surface an auth prompt instead.
            Err(e) => tracing::warn!("could not load stored credentials: {e}"),
        }
    }
    {
        let key = MachineKey::new(kind, profile_id.as_deref(), &options.host, port);
        let typed = state.typed_usernames.lock().get(&key).cloned();
        prefill_typed_username(kind, &mut options.credentials, typed);
    }

    // SSH tunnel (PRD/10 §5): dial the gateway now, so an unknown host key or
    // a failed SSH auth is reported to the caller instead of burning a
    // session on it. The connector then serves every attempt the reconnect
    // supervisor makes.
    if let Some(settings) = tunnel {
        use crate::tunnel::TunnelOutcome;
        match crate::tunnel::establish(
            &app,
            &settings,
            &options.host,
            profile_id.as_deref(),
            accept_ssh_host_key.as_deref(),
        )
        .await?
        {
            TunnelOutcome::Ready(connector) => {
                tracing::info!(session = %id, "the session will run over the ssh tunnel");
                options.connector = Some(connector);
                // VNC ONLY. The SSH layer already encrypts and authenticates
                // this path, and the classic tunnelled setup is a
                // loopback-only server offering security type None; refusing
                // it here would make the recommended configuration unusable.
                //
                // That reasoning does not transfer to RDP. Network level
                // authentication authenticates the SERVER, and an SSH gateway
                // proves the identity of the gateway, not of the Windows
                // machine reached through it, which may be a different box.
                // So an RDP session still does full TLS and NLA inside the
                // tunnel.
                if let ProtocolOptions::Vnc(vnc) = &mut options.protocol {
                    vnc.allow_insecure = true;
                }
            }
            TunnelOutcome::HostKeyPrompt {
                host,
                port,
                key_type,
                fingerprint,
            } => {
                return Ok(SessionConnectOutcome::SshHostKeyPrompt {
                    host,
                    port,
                    key_type,
                    fingerprint,
                    gateway: true,
                })
            }
            TunnelOutcome::HostKeyChanged {
                host,
                port,
                expected,
                actual,
            } => {
                return Ok(SessionConnectOutcome::SshHostKeyChanged {
                    host,
                    port,
                    expected,
                    actual,
                    gateway: true,
                })
            }
        }
    }

    // A direct SSH session verifies the host key inside its own run loop,
    // where the only way out is a disconnect message. First contact with a
    // machine therefore ended as an error string and a Close button, on a
    // machine the user had every intention of trusting and no way to say so.
    // Settle it here instead, the way the sidecar and the tunnel already do,
    // so the answer is a fingerprint to check and a button that pins it.
    if kind == ProtocolKind::Ssh && options.connector.is_none() {
        if let Some(question) =
            decide_ssh_host_key(&app, &options, accept_ssh_host_key.as_deref()).await
        {
            return Ok(question);
        }
    }

    let (event_tx, event_rx) = mpsc::channel::<SessionEvent>(256);
    let address = options.host.clone();
    let handle = driver
        .spawn(id.clone(), options, event_tx)
        .map_err(|e| e.to_string())?;

    let window_label = window.label().to_string();
    let delivered = Arc::new(std::sync::atomic::AtomicU64::new(0));
    state.sessions.lock().insert(
        id.clone(),
        SessionEntry {
            handle,
            window_label: window_label.clone(),
            profile_id: profile_id.clone(),
            address: address.clone(),
            port,
            started_at: Instant::now(),
            thumbnails: Default::default(),
            last_pointer_mask: Arc::new(std::sync::atomic::AtomicI32::new(-1)),
            facts: Default::default(),
            delivered: delivered.clone(),
        },
    );
    // The window has stopped "opening", from here the registry entry above is
    // what makes this machine count as already open.
    state.opening_windows.lock().remove(&id);
    // Announce the registration app-wide; the matching "ended" comes from the
    // forwarding task when the event stream closes.
    let _ = app.emit(
        SESSIONS_EVENT,
        serde_json::json!({
            "type": "started",
            "sessionId": &id,
            "profileId": &profile_id,
            "address": &address,
            "port": port,
            "protocol": kind,
        }),
    );
    forward_events(
        app,
        state.sessions.clone(),
        CredentialSaveCtx {
            store: state.store.clone(),
            credentials: state.credentials.clone(),
            pending: state.pending_credentials.clone(),
            prompts: state.pending_prompts.clone(),
            used: state.used_credentials.clone(),
        },
        id.clone(),
        window_label,
        SessionEndpoint {
            profile_id,
            address,
            port,
            protocol: kind,
        },
        event_rx,
        on_event,
        delivered,
    );
    Ok(SessionConnectOutcome::Started { session_id: id })
}

/// Settle a direct SSH session's host key before anything is spawned.
///
/// `None` means the key is trusted, either because it was already pinned or
/// because the user has just said so, and the connect may go ahead. `Some` is
/// a question for the user, and no session was spawned to ask it.
///
/// **It only dials for an endpoint with no pin.** That is the whole cost
/// argument: the probe exists to learn a fingerprint nobody has seen yet, and
/// once a pin exists the session's own connect checks it against the same
/// store a moment later. So the ordinary case, a machine connected to before,
/// pays nothing at all, and first contact pays one key exchange with no
/// authentication attempt behind it (see `check_host_key`).
///
/// A changed key still reaches the session rather than this function, and
/// that is correct: it is a hard stop with no button to offer, so there is
/// nothing to gain by asking earlier.
async fn decide_ssh_host_key(
    app: &AppHandle,
    options: &ConnectOptions,
    accept: Option<&str>,
) -> Option<SessionConnectOutcome> {
    // The pin store belongs to the Files sidecar, which owns the one store
    // the whole app shares. Without it there is no decision to make here and
    // the session's own verifier still runs.
    let files = app.try_state::<crate::commands::files::FilesState>()?;
    let cfg = ssh_core::SshTermOptions::from_connect_options(options).ssh;
    let store = files.host_key_verifier();
    if store.lock().get(&cfg.host, cfg.port).is_some() {
        return None;
    }

    match ssh_transport::check_host_key(&cfg, Arc::new(store)).await {
        Ok(()) => None,
        Err(ssh_transport::Error::HostKeyUnknown {
            host,
            port,
            key_type,
            fingerprint,
        }) => {
            if accept == Some(fingerprint.as_str()) {
                files.trust_host_key(&host, port, &key_type, &fingerprint);
                None
            } else {
                Some(SessionConnectOutcome::SshHostKeyPrompt {
                    host,
                    port,
                    key_type,
                    fingerprint,
                    gateway: false,
                })
            }
        }
        // Only reachable by a race: the endpoint had no pin a moment ago, so
        // something else pinned one while this probe was in flight (two
        // windows opening the same machine on first contact). The ordinary
        // changed-key stop happens inside the session, against the same
        // store, and reads the same way to the user.
        Err(ssh_transport::Error::HostKeyChanged {
            host,
            port,
            expected,
            actual,
        }) => Some(SessionConnectOutcome::SshHostKeyChanged {
            host,
            port,
            expected,
            actual,
            gateway: false,
        }),
        // Anything else is an ordinary connect failure: unreachable, refused,
        // timed out. It belongs to the session, which has the reconnect
        // supervision and the wording for it, so this stays quiet and lets
        // the real attempt report it.
        Err(e) => {
            tracing::debug!(host = %cfg.host, port = cfg.port, "host key probe did not answer: {e}");
            None
        }
    }
}

/// How long a reconnect waits for the previous incarnation of the same session
/// id to finish unwinding before giving up.
const REAP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
const REAP_POLL: std::time::Duration = std::time::Duration::from_millis(20);

/// Shut down any session still registered under `id` and wait for its
/// event-forwarding task to remove the entry.
///
/// Waiting matters: that task is the only thing that removes a session from the
/// registry, so inserting a replacement before it has run would let the old
/// task reap the *new* entry, leaving a live session that no command can
/// reach. Ok(()) means the slot is free.
async fn reap_existing_session(state: &AppState, id: &str) -> Result<(), String> {
    {
        let sessions = state.sessions.lock();
        let Some(entry) = sessions.get(id) else {
            return Ok(());
        };
        tracing::info!(session = %id, "replacing a previous session with the same id");
        entry.handle.shutdown();
    }

    let deadline = Instant::now() + REAP_TIMEOUT;
    while Instant::now() < deadline {
        tokio::time::sleep(REAP_POLL).await;
        if !state.sessions.lock().contains_key(id) {
            return Ok(());
        }
    }
    Err(format!(
        "the previous session ({id}) is still shutting down, try again in a moment"
    ))
}

/// Ask a session to close cleanly (RFB-level close, then task shutdown).
#[tauri::command]
pub async fn disconnect_session(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<(), String> {
    let sender = state.command_sender(&session_id)?;
    if sender.send(ClientCommand::Disconnect).await.is_err() {
        // Command loop already gone, force-cancel so the entry gets reaped.
        if let Some(entry) = state.sessions.lock().get(&session_id) {
            entry.handle.shutdown();
        }
    }
    Ok(())
}

/// Arrival-order gate for `send_input`, one per session.
///
/// The webview numbers every `send_input` call with `x-input-seq` and fires
/// the next one without waiting for the previous answer. It used to wait, and
/// that wait is where a click went to die: the press reached the socket in
/// about 30 ms, then the release sat for around half a second until the first
/// call's answer had made it back through a webview busy drawing. Two calls
/// in flight are two independent IPC requests the shell may run in either
/// order, so something has to keep a press ahead of its release. This does,
/// where it is cheap: a call is admitted once every lower number has been
/// queued, and until then it parks here rather than in the webview.
///
/// A number that never arrives must not wedge input for the rest of the
/// session, so a waiter is released after [`INPUT_ORDER_TIMEOUT`] and the
/// gap is logged. A late duplicate, or a call without the header (an older
/// webview, a test), is admitted as it arrives.
struct InputOrder {
    /// The sequence number admitted next. Starts at 1, matching the webview.
    next: Mutex<u64>,
    notify: tokio::sync::Notify,
}

/// How long a call waits for its predecessor before going anyway. Long enough
/// that a genuinely slow predecessor is not overtaken (a whole IPC round trip
/// under load measured about 500 ms), short enough that a lost call costs one
/// visible hitch rather than a dead session.
const INPUT_ORDER_TIMEOUT: Duration = Duration::from_millis(750);

impl InputOrder {
    fn new() -> Self {
        Self {
            next: Mutex::new(1),
            notify: tokio::sync::Notify::new(),
        }
    }

    /// Wait until `seq` is next, or a lower number was already admitted.
    /// Returns false when released by the timeout instead.
    async fn admit(&self, seq: u64, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            // Registered BEFORE the check so a `done` that lands between the
            // check and the await still wakes this waiter.
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if *self.next.lock() >= seq {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return false;
            }
        }
    }

    /// `seq` has been queued: let the next one through. Advancing past a
    /// skipped number also releases anything still waiting on it.
    fn done(&self, seq: u64) {
        {
            let mut next = self.next.lock();
            if seq + 1 > *next {
                *next = seq + 1;
            }
        }
        self.notify.notify_waiters();
    }
}

/// Per-session gates, by session id. Created on a session's first numbered
/// call and removed when the session is reaped, alongside its other state.
fn input_orders() -> &'static Mutex<HashMap<String, Arc<InputOrder>>> {
    static ORDERS: std::sync::OnceLock<Mutex<HashMap<String, Arc<InputOrder>>>> =
        std::sync::OnceLock::new();
    ORDERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Calls `done` however `send_input` exits, including an early error return:
/// a failed call that never released its number would hold every later one
/// until the timeout, once per call, for the rest of the session.
struct InputOrderDone<'a> {
    order: &'a InputOrder,
    seq: u64,
}

impl Drop for InputOrderDone<'_> {
    fn drop(&mut self) {
        self.order.done(self.seq);
    }
}

/// Raw binary input path (see FRAME_FORMAT.md "Input events").
///
/// Invoke with an `ArrayBuffer` body and an `x-session-id` header:
/// `invoke("send_input", buf, { headers: { "x-session-id": id } })`.
///
/// Never loses state-changing input. Key events, and pointer events whose
/// button mask differs from the last one seen for this session, are awaited
/// onto the command channel: if the 256-slot queue is momentarily full (a
/// stalled session, exactly when a release matters most) this briefly blocks
/// the invoke rather than dropping it, which is acceptable backpressure onto
/// the webview. Only pointer events that merely repeat the current button
/// mask (pure motion) are shed with `try_send` when the queue is full; that
/// is genuine stale-motion, safe to drop.
#[tauri::command]
pub async fn send_input(
    state: State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<(), String> {
    let session_id = request
        .headers()
        .get("x-session-id")
        .and_then(|v| v.to_str().ok())
        .ok_or("missing x-session-id header")?
        .to_string();
    let body = super::body::bytes(request.body(), "send_input")?;

    // Hold this call until every lower-numbered one has been queued. The
    // guard releases the number on every exit below, error paths included.
    let seq = request
        .headers()
        .get("x-input-seq")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let order = seq.map(|_| {
        input_orders()
            .lock()
            .entry(session_id.clone())
            .or_insert_with(|| Arc::new(InputOrder::new()))
            .clone()
    });
    let _done = match (seq, order.as_deref()) {
        (Some(seq), Some(order)) => {
            if !order.admit(seq, INPUT_ORDER_TIMEOUT).await {
                tracing::warn!(
                    session = %session_id,
                    seq,
                    "input sequence gap: admitting after the timeout"
                );
            }
            Some(InputOrderDone { order, seq })
        }
        _ => None,
    };

    let commands = framing::decode_input(&body)?;
    let (sender, last_pointer_mask) = state.command_channel(&session_id)?;
    // A person's key or button on this session is the person using it, and a
    // person outranks an agent: the shared lease moves to them, an agent
    // holding it is fenced and its keys released, and it comes back to the
    // agents once the person goes quiet. A bare pointer move is not use (a
    // mouse crossing the pane takes nothing), and neither is focusing or
    // looking at a pane, which never reaches this command at all.
    let last_mask = last_pointer_mask.load(std::sync::atomic::Ordering::Relaxed);
    let used = commands.iter().any(|command| match command {
        ClientCommand::Key { .. } => true,
        ClientCommand::Pointer { button_mask, .. } => {
            *button_mask != 0 || i32::from(*button_mask) != last_mask
        }
        _ => false,
    });
    if used {
        let _ = state.agent.person_input(&session_id);
    }
    for command in commands {
        let motion_only = if let ClientCommand::Pointer { button_mask, .. } = &command {
            let mask = *button_mask as i32;
            last_pointer_mask.swap(mask, std::sync::atomic::Ordering::Relaxed) == mask
        } else {
            false
        };
        if motion_only {
            // Pure motion repeating the last-seen button mask: stale, safe to
            // shed under backpressure instead of blocking the invoke.
            if let Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) = sender.try_send(command)
            {
                return Err("session is no longer running".into());
            }
        } else if sender.send(command).await.is_err() {
            // Key events, and pointer events that change the button mask, must
            // never be lost: this awaits room in the queue instead.
            return Err("session is no longer running".into());
        }
    }
    Ok(())
}

/// Whether `DVV_TRACE_PROTOCOL=1` is set, read once. The same switch that
/// turns on the wire trace in `vnc_core` also turns on the webview's timing
/// marks, so one env var gives the whole keystroke-to-pixel timeline.
pub fn protocol_trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DVV_TRACE_PROTOCOL").as_deref() == Ok("1"))
}

#[tauri::command]
pub fn trace_enabled() -> bool {
    let on = protocol_trace_enabled();
    tracing::debug!(on, "trace_enabled asked");
    on
}

/// One timing mark from the webview: `at` is epoch milliseconds from
/// `performance.timeOrigin + performance.now()`, so it lines up with the
/// timestamps on the Rust side of the log.
#[derive(Debug, serde::Deserialize)]
pub struct TraceMark {
    pub label: String,
    pub at: f64,
    #[serde(default)]
    pub n: u32,
}

#[tauri::command]
pub fn trace_marks(marks: Vec<TraceMark>) {
    if !protocol_trace_enabled() {
        return;
    }
    for m in marks {
        let secs = (m.at / 1000.0).floor() as i64;
        let millis = (m.at - secs as f64 * 1000.0).round() as u32;
        let day = secs.rem_euclid(86_400);
        let t = format!(
            "{:02}:{:02}:{:02}.{:03}",
            day / 3600,
            (day % 3600) / 60,
            day % 60,
            millis
        );
        tracing::info!(label = %m.label, at = %t, n = m.n, "UI mark");
    }
}

#[tauri::command]
pub async fn set_quality(
    state: State<'_, AppState>,
    session_id: String,
    preset: QualityPreset,
) -> Result<(), String> {
    send_command(&state, &session_id, ClientCommand::SetQuality(preset)).await
}

#[tauri::command]
pub async fn request_resize(
    state: State<'_, AppState>,
    session_id: String,
    width: u16,
    height: u16,
) -> Result<(), String> {
    send_command(
        &state,
        &session_id,
        ClientCommand::RequestResize { width, height },
    )
    .await
}

/// How many framebuffer bytes may be sent to a window that has not said it
/// received them, before frames are held back. Far above anything a working
/// window has outstanding, which is a few frames at most.
const MAX_UNDELIVERED: u64 = 128 * 1024 * 1024;

/// The window saying it received `bytes` more of this session's frames.
#[tauri::command]
pub fn frames_delivered(state: State<'_, AppState>, session_id: String, bytes: u64) {
    if let Some(entry) = state.sessions.lock().get(&session_id) {
        entry
            .delivered
            .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Force a full (non-incremental) framebuffer update.
#[tauri::command]
pub async fn refresh_session(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    send_command(&state, &session_id, ClientCommand::Refresh).await
}

/// Keep re-fetching the whole screen every second.
///
/// The manual override for servers whose damage tracking cannot be trusted:
/// no inference of ours decides when the picture is stale, it is simply
/// refetched. Costs real bandwidth, which is why it is a switch and not a
/// default.
#[tauri::command]
pub async fn set_always_refresh(
    state: State<'_, AppState>,
    session_id: String,
    enabled: bool,
) -> Result<(), String> {
    send_command(
        &state,
        &session_id,
        ClientCommand::SetAlwaysRefresh(enabled),
    )
    .await
}

#[tauri::command]
pub async fn set_view_only(
    state: State<'_, AppState>,
    session_id: String,
    view_only: bool,
) -> Result<(), String> {
    send_command(&state, &session_id, ClientCommand::SetViewOnly(view_only)).await
}

/// Keyboard mode: `true` prefers QEMU scancodes ("match the remote layout"),
/// `false` sends layout-aware keysyms only ("match my local layout").
#[tauri::command]
pub async fn set_prefer_scancodes(
    state: State<'_, AppState>,
    session_id: String,
    prefer: bool,
) -> Result<(), String> {
    send_command(
        &state,
        &session_id,
        ClientCommand::SetPreferScancodes(prefer),
    )
    .await
}

/// Push local clipboard text to the remote (text is user data, sent verbatim).
#[tauri::command]
pub async fn send_clipboard(
    state: State<'_, AppState>,
    session_id: String,
    text: String,
) -> Result<(), String> {
    send_command(&state, &session_id, ClientCommand::ClipboardText(text)).await
}

/// Write text the remote copied into the OS clipboard.
///
/// This deliberately does not go through `navigator.clipboard` in the webview:
/// WebKit (macOS/Linux) only honours `writeText()` while a user gesture is
/// still active, and remote clipboard text arrives from the socket, long after
/// any click. The write has to happen natively or it silently does nothing.
#[tauri::command]
pub fn set_local_clipboard(app: AppHandle, text: String) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

/// Read the OS clipboard for a push to the remote. Same reasoning as
/// [`set_local_clipboard`]: `navigator.clipboard.readText()` is gesture- and
/// permission-gated in the webview.
#[tauri::command]
pub fn read_local_clipboard(app: AppHandle) -> Result<String, String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().read_text().map_err(|e| e.to_string())
}

/// Reset the reconnect backoff and retry immediately.
#[tauri::command]
pub async fn reconnect_now(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    send_command(&state, &session_id, ClientCommand::ReconnectNow).await
}

/// Release every pressed key (window blur / disconnect safety).
#[tauri::command]
pub async fn release_all_keys(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<(), String> {
    send_command(&state, &session_id, ClientCommand::ReleaseAllKeys).await
}

/// Accept a server key at the TOFU prompt. When `permanent`, the SHA-256 SPKI
/// pin is also persisted in the (host, port, scheme)-keyed pin table so future
/// connects verify against it.
///
/// `scheme` comes straight back from the prompt that raised it, the UI echoes
/// what it was asked about. It is never inferred here: storing a fingerprint
/// under the wrong scheme would make the next connection over that path see a
/// changed identity for a server that changed nothing.
#[tauri::command]
pub async fn trust_certificate(
    state: State<'_, AppState>,
    session_id: String,
    fingerprint: String,
    permanent: bool,
    scheme: vnc_core::PinScheme,
) -> Result<(), String> {
    // Endpoint captured before awaiting so the registry lock isn't held.
    let (endpoint, redirected) = {
        let sessions = state.sessions.lock();
        let entry = sessions.get(&session_id);
        (
            entry.map(|e| (e.address.clone(), e.port)),
            entry.is_some_and(|e| e.facts.lock().redirected),
        )
    };

    send_command(
        &state,
        &session_id,
        ClientCommand::TrustCertificate {
            fingerprint: fingerprint.clone(),
            permanent,
            scheme,
        },
    )
    .await?;

    // After a Server Redirection the RDP certificate is the target's, and
    // the only key this table has for it is the dialled address. Storing it
    // there would overwrite the broker's pin, and the next connection would
    // meet the broker's key and call it a changed identity (issue #111). The
    // session keeps the approval for as long as it lives; it is not written.
    let permanent = permanent && !keeps_pin_of_dialled_address(redirected, scheme);
    if permanent {
        if let Some((host, port)) = endpoint {
            let store = state.store.clone();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let pin = approval_pin(host, port, scheme, &fingerprint, now);
            super::blocking(move || store.save_cert_pin(&pin)).await?;
        }
    }
    Ok(())
}

/// The pins a connect dials with, from the rows stored for its endpoint.
///
/// The connect path and the tests share this, so what the tests store and
/// read back is what a real connection is handed.
fn pins_from_rows(rows: Vec<vnc_store::CertPin>) -> vnc_core::CertPins {
    let mut pins = vnc_core::CertPins::default();
    for pin in rows {
        match vnc_core::PinScheme::parse(&pin.scheme) {
            Some(scheme) => pins.set(scheme, Some(pin.sha256_spki)),
            // A row from a newer build. Ignored, never guessed at: a pin
            // applied to the wrong key is worse than no pin.
            None => tracing::warn!(
                scheme = %pin.scheme,
                "ignoring a stored pin with an unrecognised scheme"
            ),
        }
    }
    pins
}

/// The row `trust_certificate` stores for an approved key.
///
/// The fingerprint is written in the one colon form people are shown
/// (`vnc_transport::display_fingerprint`), whatever form the answer came back
/// in. The comparison never cared about the form, but an error message or a
/// support log that prints the stored value then reads the same as the key
/// the server presents (issue #111).
fn approval_pin(
    host: String,
    port: u16,
    scheme: vnc_core::PinScheme,
    fingerprint: &str,
    now: i64,
) -> vnc_store::CertPin {
    vnc_store::CertPin {
        host,
        port,
        scheme: scheme.as_str().to_string(),
        sha256_spki: vnc_transport::display_fingerprint(fingerprint),
        // Subject is refreshed by the transport layer on the next
        // successful verification; the pin itself is the fingerprint.
        subject: String::new(),
        first_trusted_at: now,
        last_seen_at: now,
        security_type: None,
    }
}

/// True when an approval of a `scheme` key belongs to some other machine
/// than the dialled address, so it must not be stored under that address.
/// Only the RDP certificate moves with a redirection; an RD Gateway is the
/// same machine before and after.
fn keeps_pin_of_dialled_address(redirected: bool, scheme: vnc_core::PinScheme) -> bool {
    redirected && scheme == vnc_core::PinScheme::RdpTls
}

/// Answer a `credentials-required` prompt (PRD/10 §3.4).
///
/// The session is parked mid-handshake waiting for exactly this; the core
/// resumes authentication with what arrives here. `username` must be `None`
/// for password-only methods.
///
/// SECURITY INVARIANT: `save` does **not** write anything yet. The credential
/// is held in memory as a [`PendingCredentialSave`] and only reaches the
/// keychain when this session reports `SessionState::Connected`, a password
/// the server rejects is never persisted. Nothing is ever returned to the
/// webview; there is deliberately no `get_password` counterpart.
#[tauri::command]
pub async fn provide_credentials(
    state: State<'_, AppState>,
    session_id: String,
    username: Option<String>,
    // Logon domain. `None` for every VNC method, and for an RDP logon with
    // no domain (a local account, or a UPN in `username`). Being an
    // `Option`, a webview build that omits the key still invokes
    // successfully; that is the whole compatibility story for this command.
    domain: Option<String>,
    password: String,
    save: bool,
) -> Result<(), String> {
    // Resolve the sender first so an unknown session id rejects *before* the
    // secret is copied anywhere.
    let (sender, protocol, machine) = {
        let sessions = state.sessions.lock();
        let entry = sessions
            .get(&session_id)
            .ok_or_else(|| format!("unknown session: {session_id}"))?;
        (
            entry.handle.commands.clone(),
            entry.protocol(),
            entry.machine_key(),
        )
    };

    // The question has been answered; a late-subscribing window must not be
    // handed a stale prompt.
    state.pending_prompts.lock().remove(&session_id);

    let domain = domain.filter(|d| !d.trim().is_empty());

    // Kept, unproven, whatever the box says: if the server takes it, this is
    // the credential "Add to saved hosts" can offer to keep. A failed attempt
    // drops it, and so does the session ending.
    state.used_credentials.lock().insert(
        session_id.clone(),
        UsedCredential {
            credential: PendingCredentialSave {
                protocol,
                username: username.clone(),
                domain: domain.clone(),
                password: password.clone(),
            },
            remember: save,
            proven: false,
        },
    );

    if save {
        state.pending_credentials.lock().insert(
            session_id.clone(),
            PendingCredentialSave {
                protocol,
                username: username.clone(),
                domain: domain.clone(),
                password: password.clone(),
            },
        );
    } else {
        // An explicit "don't remember" also revokes an earlier attempt's intent.
        state.pending_credentials.lock().remove(&session_id);
    }

    let username = qualified_username(protocol, username, domain.as_deref());
    // Kept whatever happens next, so a retry after this attempt fails is
    // prefilled with it (see `AppState::typed_usernames`).
    if let Some(name) = username.as_deref().filter(|n| !n.trim().is_empty()) {
        state
            .typed_usernames
            .lock()
            .insert(machine, name.to_string());
    }

    let result = sender
        .send(ClientCommand::ProvideCredentials {
            username,
            password,
            save,
        })
        .await
        .map_err(|_| "session is no longer running".to_string());
    if result.is_err() {
        state.pending_credentials.lock().remove(&session_id);
        drop_unproven_used(&state.used_credentials, &session_id);
    }
    result
}

/// What [`session_credential_state`] tells the webview. Never the secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCredentialState {
    /// The session signed in with a credential typed at its prompt, and the
    /// server accepted it.
    pub used: bool,
    /// That credential has a user name as well as a password.
    pub has_username: bool,
    /// "Remember" was ticked when it was typed.
    pub remembered: bool,
}

/// Only a proven credential counts: one the server has not accepted is never
/// offered for saving, the same rule as "Remember".
fn credential_state_of(used: Option<&UsedCredential>) -> SessionCredentialState {
    match used.filter(|u| u.proven) {
        Some(u) => SessionCredentialState {
            used: true,
            has_username: u
                .credential
                .username
                .as_deref()
                .is_some_and(|n| !n.trim().is_empty()),
            remembered: u.remember,
        },
        None => SessionCredentialState::default(),
    }
}

/// Whether this session signed in with a credential it could be saved with.
///
/// For "Add to saved hosts" on a tab, which offers "Also save the password
/// used for this session" only when there is one.
#[tauri::command]
pub fn session_credential_state(
    state: State<'_, AppState>,
    session_id: String,
) -> SessionCredentialState {
    credential_state_of(state.used_credentials.lock().get(&session_id))
}

/// Whether a saved host is the machine this session is connected to.
///
/// Binding a session to the wrong host would make its next reconnect dial
/// somewhere else, with somebody else's password, so this is checked rather
/// than trusted from the webview.
fn host_matches_session(profile: &vnc_store::HostProfile, address: &str, port: u16) -> bool {
    same_address(&profile.address, address) && profile.port == port
}

/// Whether two spellings of an address name the same machine: case, a
/// trailing dot and surrounding space as `vnc_store::normalize_address` has
/// it, plus the square brackets an IPv6 literal may or may not carry.
pub(crate) fn same_address(a: &str, b: &str) -> bool {
    fn key(address: &str) -> String {
        let normal = vnc_store::normalize_address(address);
        match normal.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            Some(inner) => inner.to_string(),
            None => normal,
        }
    }
    key(a) == key(b)
}

/// The saved host a connect may take its stored secrets and its settings
/// from, given the address and port it was asked to dial.
///
/// The webview names both the host and the endpoint, and the two used to be
/// trusted to agree. They are now checked: a saved host's password, gateway
/// password, key passphrase and tunnel are for that host's own address and
/// port and nowhere else. Every legitimate caller resolves the endpoint FROM
/// the profile (`open_session_window`, the agent plane), so they always
/// agree, and the only honest mismatch is a host edited while one of its
/// sessions was open. That connect is refused rather than quietly dialled
/// without the profile: a refusal says what happened, where an ad hoc
/// connect would drop the host's settings and could offer to save the old
/// address as a second host. Reopening the host from the library dials the
/// new address.
///
/// A named host that no longer exists has no address to check and no
/// secrets worth reading, so the connect goes ahead as an ad hoc one.
fn saved_host_for_dial(
    profile: Option<vnc_store::HostProfile>,
    address: &str,
    port: u16,
) -> Result<Option<vnc_store::HostProfile>, String> {
    match profile {
        Some(p) if !host_matches_session(&p, address, port) => Err(format!(
            "The saved host \"{}\" is now set to a different address or port. Open it again from the library to connect.",
            p.friendly_name
        )),
        other => Ok(other),
    }
}

/// What [`bind_session_to_host`] did.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BindSessionOutcome {
    /// The credential was handed to the credential store. On a locked
    /// encrypted file the store asks for the master password and writes it
    /// after the unlock, as it does for every other save.
    pub credentials_saved: bool,
}

/// Make a session that was opened without a saved host a session of
/// `host_id` from now on.
///
/// The webview saves the host first (`save_host`), then calls this. The live
/// connection is not touched. From here the session's thumbnail goes to the
/// host, opening the host finds this session instead of dialling a second
/// one, and the next connect reads the host's settings and stored password.
/// With `save_credentials`, the credential the session signed in with is
/// stored against the host, merged over whatever the host already had, but
/// only if the server accepted it.
///
/// Broadcasts `host-adopted` on `sessions://event`, the same event a remembered
/// password in an ad hoc session sends, so every window treats both alike.
#[tauri::command]
pub async fn bind_session_to_host(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    host_id: String,
    save_credentials: bool,
) -> Result<BindSessionOutcome, String> {
    let store = state.store.clone();
    let lookup = host_id.clone();
    let profile = super::blocking(move || store.get_host(&lookup))
        .await?
        .ok_or_else(|| "That saved host no longer exists.".to_string())?;

    let (protocol, facts) = {
        let mut sessions = state.sessions.lock();
        let entry = sessions
            .get_mut(&session_id)
            .ok_or_else(|| "This session has already ended.".to_string())?;
        if !host_matches_session(&profile, &entry.address, entry.port) {
            return Err("That saved host is for a different address.".to_string());
        }
        let facts = entry.profile_id.is_none().then(|| entry.facts.clone());
        entry.profile_id = Some(profile.id.clone());
        (entry.protocol(), facts)
    };

    if let Some(facts) = facts {
        let store = state.store.clone();
        let id = profile.id.clone();
        if let Err(error) =
            super::blocking(move || record_saved_connection(&facts, &store, &id)).await
        {
            tracing::warn!(profile = %profile.id, "failed to record the connection: {error}");
        }
    }

    let credential = save_credentials
        .then(|| {
            state
                .used_credentials
                .lock()
                .get(&session_id)
                .filter(|u| u.proven)
                .map(|u| u.credential.clone())
        })
        .flatten();
    let credentials_saved = credential.is_some();
    if let Some(credential) = credential {
        let store = state.store.clone();
        let credentials = state.credentials.clone();
        let id = profile.id.clone();
        super::blocking(move || {
            write_credentials(&store, &credentials, &id, &credential);
            Ok::<(), String>(())
        })
        .await?;
    }

    tracing::info!(
        session = %session_id, profile = %profile.id, credentials_saved,
        "saved a session as a host"
    );
    let _ = app.emit(
        SESSIONS_EVENT,
        serde_json::json!({
            "type": "host-adopted",
            "sessionId": session_id,
            "profileId": profile.id,
            "address": profile.address,
            "port": profile.port,
            "protocol": protocol,
        }),
    );
    Ok(BindSessionOutcome { credentials_saved })
}

/// Fold a separate domain back into the user name for the wire.
///
/// `ClientCommand::ProvideCredentials` carries no domain field, and the RDP
/// driver already splits a down-level `DOMAIN\user` before it builds the
/// CredSSP identity, so `DOMAIN\user` is the one shape that survives the
/// existing command unchanged. The keychain still stores the two separately,
/// which is what the host editor shows and what the next connect reads.
///
/// A name that already carries a domain is left alone, and so is a UPN: an
/// RDP server accepts `alice@corp.example` with an empty domain, and pinning
/// a NetBIOS domain in front of one fails against Entra ID and against any
/// forest whose NetBIOS name is not the DNS label.
fn qualified_username(
    protocol: ProtocolKind,
    username: Option<String>,
    domain: Option<&str>,
) -> Option<String> {
    let (ProtocolKind::Rdp, Some(domain), Some(user)) = (protocol, domain, username.as_deref())
    else {
        return username;
    };
    if user.contains('\\') || user.contains('@') || user.is_empty() {
        return username;
    }
    Some(format!("{domain}\\{user}"))
}

/// Answer a `mac-session-choice`: `share` asks the person at the Mac to share
/// their screen, otherwise a separate session. Dismissing the choice is
/// `cancel_credentials`, and a disconnect withdraws a request still waiting.
#[tauri::command]
pub async fn choose_mac_session(
    state: State<'_, AppState>,
    session_id: String,
    share: bool,
) -> Result<(), String> {
    send_command(
        &state,
        &session_id,
        ClientCommand::ChooseMacSession { share },
    )
    .await
}

/// Dismiss a `credentials-required` prompt: abandon the connection attempt and
/// forget anything the user had asked to remember.
#[tauri::command]
pub async fn cancel_credentials(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<(), String> {
    state.pending_credentials.lock().remove(&session_id);
    state.pending_prompts.lock().remove(&session_id);
    send_command(&state, &session_id, ClientCommand::CancelCredentials).await
}

/// The credential prompt this session is currently blocked on, if any.
///
/// Tauri events are fire-and-forget, so a `credentials-required` emitted
/// before the session window finished registering its `listen()` handler is
/// gone for good, and the handshake reaches the prompt within milliseconds on
/// a LAN host. The frontend calls this immediately after subscribing so a
/// missed event still surfaces the dialog instead of hanging until something
/// else disconnects the session.
///
/// Returns only the *question* (method, kind, attempt, error), never an
/// answer, and never a secret.
#[tauri::command]
pub fn pending_credential_request(
    state: State<'_, AppState>,
    session_id: String,
) -> Option<vnc_core::CredentialRequest> {
    state.pending_prompts.lock().get(&session_id).cloned()
}

/// What the person at a Boundary computer last allowed: `{ control, tools,
/// clipboard, displays }`, where `clipboard` is `{ write, read }` or null from
/// a computer that predates clipboard over Boundary, and `displays` the last
/// `boundary-displays` event or null from one that offers no choice;
/// or `None` before the computer has answered or for another protocol.
///
/// The window is told with a `boundary-control` event, once, when it changes.
/// A window that subscribed after that, or missed it, asks here instead of
/// staying view only for the whole session.
#[tauri::command]
pub fn boundary_permission(
    state: State<'_, AppState>,
    session_id: String,
) -> Option<serde_json::Value> {
    let sessions = state.sessions.lock();
    let facts = sessions.get(&session_id)?.facts.lock();
    let control = facts.control?;
    Some(serde_json::json!({
        "control": control,
        "tools": facts.tools,
        "clipboard": facts.clipboard.map(|c| serde_json::json!({ "write": c.write, "read": c.read })),
        "displays": facts.displays,
    }))
}

/// One row of [`list_active_sessions`], the same identity every
/// [`SESSIONS_EVENT`] broadcast carries.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveSession {
    pub session_id: String,
    pub profile_id: Option<String>,
    pub address: String,
    pub port: u16,
    /// `"vnc"` or `"rdp"`. A webview that predates this field ignores it.
    pub protocol: ProtocolKind,
}

/// Every session that is currently live, for the Library to seed its
/// connected-machine map on mount, events only cover changes that happen
/// after it subscribed.
///
/// Entries whose session is already unwinding (`is_live()` false) are
/// filtered out: the registry briefly holds corpses between a session dying
/// and its forwarding task reaping the entry, and those will announce
/// themselves as `ended` shortly anyway.
#[tauri::command]
pub fn list_active_sessions(state: State<'_, AppState>) -> Result<Vec<ActiveSession>, String> {
    Ok(state
        .sessions
        .lock()
        .iter()
        .filter(|(_, entry)| entry.is_live())
        .map(|(id, entry)| ActiveSession {
            session_id: id.clone(),
            profile_id: entry.profile_id.clone(),
            address: entry.address.clone(),
            port: entry.port,
            protocol: entry.protocol(),
        })
        .collect())
}

/// Save a thumbnail for the session's host profile (PRD/03 §3).
///
/// The session window's renderer already holds the current frame, so it
/// sends the raw RGBA pixels here (no extra frame-export API in vnc-core,
/// no base64); `vnc_store` does the SIMD downscale + PNG encode:
/// `invoke("capture_thumbnail", rgbaBuf, { headers: { "x-session-id": id,
/// "x-width": w, "x-height": h } })`.
///
/// Row order is top-down, matching the framebuffer as decoded: the webview's
/// `readFramebufferRGBA()` reads back an FBO whose colour attachment IS the
/// frame texture, so `readPixels` returns rows in texture-upload order and
/// needs no vertical flip.
///
/// Silently does nothing (rather than erroring) when there is no host to
/// attach the image to, ad-hoc sessions, or when the capture arrives inside
/// the debounce window; see [`crate::thumbnail`]. On success every window is
/// told through `library://thumbnail` so the Library can re-read the tile
/// without an app restart.
#[tauri::command]
pub fn capture_thumbnail(
    app: AppHandle,
    state: State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<(), String> {
    fn header(request: &tauri::ipc::Request<'_>, name: &str) -> Result<String, String> {
        request
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .ok_or_else(|| format!("missing {name} header"))
    }
    let session_id = header(&request, "x-session-id")?;
    let width: u32 = header(&request, "x-width")?
        .parse()
        .map_err(|_| "invalid x-width header".to_string())?;
    let height: u32 = header(&request, "x-height")?
        .parse()
        .map_err(|_| "invalid x-height header".to_string())?;
    let bytes = super::body::bytes(request.body(), "capture_thumbnail")?.into_owned();
    // Geometry and body are both webview-supplied, bound them and require an
    // exact RGBA8888 length before handing anything to the store.
    crate::thumbnail::validate_frame(width, height, bytes.len())?;

    let Some(profile_id) = state.claim_thumbnail(&session_id, Instant::now()) else {
        return Ok(());
    };
    let store = state.store.clone();
    // Resize + PNG encode is a few ms of CPU, keep it off the IPC path.
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(e) = store.save_thumbnail(&profile_id, &bytes, width, height) {
            tracing::warn!(profile = %profile_id, "failed to save thumbnail: {e}");
            return;
        }
        let captured_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        tracing::debug!(profile = %profile_id, "stored library thumbnail");
        // Broadcast: the Library lives in a different window from the session
        // that captured this, and caches the tile image by host id.
        if let Err(e) = app.emit(
            crate::thumbnail::THUMBNAIL_EVENT,
            serde_json::json!({ "hostId": profile_id, "capturedAt": captured_at }),
        ) {
            tracing::warn!("could not announce the new thumbnail: {e}");
        }
    });
    Ok(())
}

/// Preference key: may one machine have more than one session window open at
/// a time? Default **false**, connecting to a machine that is already open
/// focuses the window it is already in.
///
/// Lives in the store's KV table rather than the webview, because the decision
/// is made here, in `open_session_window`.
pub const ALLOW_MULTIPLE_SESSIONS_KEY: &str = "allow_multiple_sessions_per_host";

/// Interpret the stored value. Anything but an explicit "on" means off, so a
/// missing, empty or corrupt setting lands on the safe default.
fn allow_multiple_sessions(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim),
        Some("true") | Some("1") | Some("yes") | Some("on")
    )
}

/// Should this connect gesture focus an already-open window instead of
/// starting a second session? `lookup` is only run when it could matter.
fn window_to_focus(
    allow_multiple: bool,
    force_new: bool,
    lookup: impl FnOnce() -> Option<ExistingWindow>,
) -> Option<ExistingWindow> {
    if allow_multiple || force_new {
        return None;
    }
    lookup()
}

/// Where the session the user asked for is being shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionTarget {
    /// A window of its own, label `session-<id>`, built by the shell.
    Window,
    /// A tab inside the main window. The shell resolves and claims the session
    /// but builds nothing; the library webview mounts the viewer itself.
    Tab,
}

/// Connection parameters for a session the caller has to mount itself.
///
/// Exactly what [`windows::SessionWindowParams`] puts in a session window's
/// query string, handed back as data instead, because a tab has no URL of its
/// own to read them from.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTabParams {
    pub profile_id: Option<String>,
    pub address: String,
    pub port: u16,
    pub name: String,
    /// Unconditionally present, unlike the window's query key: this is a
    /// fresh JSON payload with no legacy readers.
    pub protocol: ProtocolKind,
}

/// What [`open_session_window`] did.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionWindowOutcome {
    /// The session id of the window the user is now looking at, the new one,
    /// or the existing one when it was reused.
    pub session_id: String,
    /// True when an already-open window was brought to the front instead of a
    /// second connection being made.
    pub reused: bool,
    /// Window or tab. A reuse reports where the session it found already lives,
    /// which is not necessarily where a new one would have gone.
    pub target: SessionTarget,
    /// Present only for a NEW tab: nothing has connected yet and the caller
    /// needs these to mount the viewer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<SessionTabParams>,
}

/// Create (or focus) the viewer window for a session.
///
/// Called two ways from the library:
///   `invoke("open_session_window", { profileId })`, saved host
///   `invoke("open_session_window", { address, port })`, ad-hoc connect
///
/// For a saved host the endpoint and display name are resolved here from the
/// store, so the webview never has to fetch the profile just to connect. The
/// window loads `index.html?sessionId=…&address=…&port=…&name=…[&profileId=…]`
/// (label `session-<id>`) and connects itself; `CloseRequested` is wired
/// app-wide in `lib.rs` to disconnect the session.
///
/// ONE WINDOW PER MACHINE (default): if that machine already has a live
/// session, its window is restored and focused and no second connection is
/// made, every connect gesture in the UI (double-click, the tile's Connect,
/// the context menu, the palette, quick connect, a Nearby tile) funnels
/// through here, so they all behave the same. `allow_multiple_sessions_per_host`
/// turns that off; `force_new` is the per-call escape hatch behind it, used by
/// the explicit "Connect in new window" command.
///
/// TABBED VIEW (`as_tab`): the caller wants the session shown as a tab inside
/// the library window rather than in a window of its own. Everything above
/// still happens here, profile resolution, the machine key, the one-per-machine
/// rule, claiming the session id, so both modes obey one set of rules and a
/// machine already open in a window is still found when the preference has
/// since been switched to tabs. The only thing that changes is the last step:
/// no window is built, and the resolved parameters come back for the caller to
/// mount the viewer with.
///
/// Returns the session id the user ends up in, whether it was an existing one,
/// and where it is being shown.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // the invoke surface is the contract
pub async fn open_session_window(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: Option<String>,
    profile_id: Option<String>,
    address: Option<String>,
    port: Option<u16>,
    title: Option<String>,
    // The protocol for an ad-hoc connect. A saved host resolves it from the
    // profile, exactly as it already resolves address, port and name.
    protocol: Option<String>,
    force_new: Option<bool>,
    as_tab: Option<bool>,
    // An agent's open. Nothing is raised or focused, so whatever the person
    // is doing keeps the screen and the keyboard.
    background: Option<bool>,
) -> Result<SessionWindowOutcome, String> {
    let quiet = background == Some(true);
    let id = match session_id {
        Some(id) => {
            validate_session_id(&id)?;
            id
        }
        None => uuid::Uuid::new_v4().to_string(),
    };

    // Saved profile: resolve endpoint + name from the store. Explicit
    // address/port arguments still win, so a profile can be dialled at an
    // override endpoint.
    let mut resolved_address = address;
    let mut resolved_port = port;
    let mut name = title;
    let mut resolved_protocol = protocol;
    if let Some(pid) = &profile_id {
        let store = state.store.clone();
        let lookup = pid.clone();
        let profile = super::blocking(move || store.get_host(&lookup))
            .await?
            .ok_or_else(|| format!("unknown host profile: {pid}"))?;
        resolved_address.get_or_insert(profile.address);
        resolved_port.get_or_insert(profile.port);
        name.get_or_insert(profile.friendly_name);
        resolved_protocol.get_or_insert(profile.protocol);
    }
    let kind = resolve_protocol(resolved_protocol.as_deref(), None)?;

    let address = resolved_address.ok_or("open_session_window needs a profileId or an address")?;
    // The registry answers "what port does this protocol default to", so 5900
    // and 3389 live on the protocol rather than as literals here.
    let port = resolved_port.unwrap_or_else(|| {
        state
            .protocols
            .get(kind)
            .map(|d| d.default_port())
            .unwrap_or_else(|| kind.default_port())
    });
    let name = name
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| address.clone());

    let key = MachineKey::new(kind, profile_id.as_deref(), &address, port);

    // One window per machine, unless the user opted out (globally or for this
    // one call). Reading the setting here, not in the webview, is what makes
    // every entry point obey it.
    let allow_multiple = allow_multiple_sessions(
        state
            .store
            .get_setting(ALLOW_MULTIPLE_SESSIONS_KEY)
            .unwrap_or_default()
            .as_deref(),
    );
    let existing = window_to_focus(allow_multiple, force_new == Some(true), || {
        let app = app.clone();
        let window_exists = move |label: &str| app.get_webview_window(label).is_some();
        state.existing_window_for_machine(&key, Instant::now(), &window_exists)
    });
    if let Some(existing) = existing {
        // A session that is already a TAB has no window of its own to raise:
        // the library window is the one it lives in, and selecting the tab is
        // the caller's job. Report it and let them.
        if existing.window_label == windows::MAIN_WINDOW_LABEL {
            if !quiet {
                windows::focus_session_window(&app, windows::MAIN_WINDOW_LABEL);
            }
            tracing::info!(
                session = %existing.session_id,
                "already connected to this machine, selecting the existing tab"
            );
            return Ok(SessionWindowOutcome {
                session_id: existing.session_id,
                reused: true,
                target: SessionTarget::Tab,
                params: None,
            });
        }
        // Only report it as reused if the window really is still there;
        // `focus_session_window` says so, and anything else falls through to a
        // normal connect rather than leaving the user with nothing.
        let still_there = if quiet {
            app.get_webview_window(&existing.window_label).is_some()
        } else {
            windows::focus_session_window(&app, &existing.window_label)
        };
        if still_there {
            tracing::info!(
                session = %existing.session_id,
                "already connected to this machine, focusing the existing window"
            );
            return Ok(SessionWindowOutcome {
                session_id: existing.session_id,
                reused: true,
                target: SessionTarget::Window,
                params: None,
            });
        }
    }

    // Claim the machine before anything is built: the webview will not call
    // `connect_session` for a few hundred milliseconds, and a second connect
    // gesture inside that gap must find this one.
    if as_tab == Some(true) {
        state.note_opening_window(&id, key, windows::MAIN_WINDOW_LABEL.to_string());
        return Ok(SessionWindowOutcome {
            session_id: id,
            reused: false,
            target: SessionTarget::Tab,
            params: Some(SessionTabParams {
                profile_id,
                address,
                port,
                name,
                protocol: kind,
            }),
        });
    }

    let params = windows::SessionWindowParams {
        session_id: &id,
        profile_id: profile_id.as_deref(),
        address: &address,
        port,
        name: &name,
        protocol: kind,
        focus: !quiet,
    };
    state.note_opening_window(&id, key, windows::session_label(&id));
    if let Err(e) = windows::open_session_window(&app, &params, &name) {
        state.opening_windows.lock().remove(&id);
        return Err(e.to_string());
    }
    Ok(SessionWindowOutcome {
        session_id: id,
        reused: false,
        target: SessionTarget::Window,
        params: None,
    })
}

/// Give up a session id that was claimed but never connected.
///
/// `open_session_window` claims the machine before anything is built, so a
/// second connect gesture in the gap before `connect_session` arrives finds the
/// first. A session WINDOW that goes away in that gap releases the claim by
/// ceasing to exist, which is what `find_opening_window`'s window-existence
/// check notices. A tab has no window of its own to disappear: its claim names
/// the library window, which is still very much there, so it would sit on the
/// machine for the full `OPENING_GRACE` and answer the next connect with
/// "already open". Closing a tab calls this instead.
#[tauri::command]
pub fn release_session_claim(state: State<'_, AppState>, session_id: String) {
    state.opening_windows.lock().remove(&session_id);
}

/// Enter/leave fullscreen for a session window, optionally on a specific
/// monitor (position-then-fullscreen pattern, PRD/05 §5).
#[tauri::command]
pub async fn fullscreen_session(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    fullscreen: bool,
    monitor_index: Option<usize>,
) -> Result<(), String> {
    validate_session_id(&session_id)?;
    // A session shown as a tab has no `session-<id>` window, so the window to
    // put fullscreen is whichever one the session actually registered itself
    // against. Asked which window, NOT defaulted to the library: falling back
    // to `main` unconditionally would throw the library into fullscreen with no
    // session in it whenever this raced a session window closing.
    let label = state
        .sessions
        .lock()
        .get(&session_id)
        .map(|entry| entry.window_label.clone())
        .unwrap_or_else(|| windows::session_label(&session_id));
    let window = app
        .get_webview_window(&label)
        .ok_or_else(|| format!("no window for session {session_id}"))?;
    windows::set_fullscreen_on_monitor(&window, monitor_index, fullscreen)
}

/// Leave full screen in the window that asks, and bring its menu bar back.
///
/// The library asks when the session it was showing full screen goes away
/// (issue #156). On Windows and Linux full screen also hides the menu and the
/// title bar, so with no session there is no toolbar and no shortcut left to
/// get out with, and the window could not even be closed.
#[tauri::command]
pub async fn leave_fullscreen(window: tauri::WebviewWindow) -> Result<(), String> {
    if !window.is_fullscreen().unwrap_or(false) {
        return Ok(());
    }
    windows::set_fullscreen_on_monitor(&window, None, false)
}

async fn send_command(
    state: &AppState,
    session_id: &str,
    command: ClientCommand,
) -> Result<(), String> {
    let sender = state.command_sender(session_id)?;
    sender
        .send(command)
        .await
        .map_err(|_| "session is no longer running".to_string())
}

/// Forget every trusted key pin for an endpoint.
///
/// Every scheme goes, TLS certificate and RA2 key alike. The user is saying
/// "stop trusting this machine", not "stop trusting its TLS certificate
/// specifically", and leaving one behind would keep the endpoint half-trusted
/// with no UI that explains why.
///
/// Without this a pin mismatch is unrecoverable: it is deliberately a hard stop
/// that cannot be clicked through (PRD/10 §4.3), so a server that is
/// legitimately rebuilt, new TLS cert, new RA2 key, would lock the user out
/// of that host permanently with no way back. Forgetting returns it to
/// first-contact state, where the normal trust-on-first-use prompt applies.
///
/// The next connection is therefore unverified again, which is exactly why this
/// is an explicit, deliberate action rather than an automatic recovery.
#[tauri::command]
pub async fn forget_certificate(
    state: State<'_, AppState>,
    host: String,
    port: u16,
) -> Result<(), String> {
    let store = state.store.clone();
    let host_for_log = host.clone();
    let removed = super::blocking(move || store.delete_cert_pins(&host, port)).await?;
    tracing::info!(host = %host_for_log, port, removed, "forgot the stored key pins");
    Ok(())
}

#[cfg(test)]
mod boundary_display_tests {
    use super::*;
    use crate::state::SessionFacts;

    fn two() -> Vec<remote_core::HostDisplay> {
        [(10, 0, true), (1, 1920, false)]
            .map(|(id, x, primary)| remote_core::HostDisplay {
                id,
                name: format!("DISPLAY{id}"),
                x,
                y: 0,
                width: 1920,
                height: 1080,
                primary,
            })
            .to_vec()
    }

    #[test]
    fn a_switch_is_told_from_a_list_that_only_changed() {
        let mut facts = SessionFacts::default();
        // The first list is no switch: nothing was read off another display.
        assert!(!note_displays(&mut facts, &two(), 10));
        assert!(!note_displays(&mut facts, &two()[..1], 10));
        assert!(note_displays(&mut facts, &two(), 1));
        // A link that went and came back to the main display is one.
        assert!(!note_displays(&mut facts, &[], 0));
        assert!(facts.displays.is_none());
        assert!(note_displays(&mut facts, &two(), 10));
    }

    #[test]
    fn a_window_that_asks_later_reads_what_the_event_said() {
        let mut facts = SessionFacts::default();
        note_displays(&mut facts, &two(), 1);
        let told = displays_json(&two(), 1);
        assert_eq!(facts.displays.as_ref(), Some(&told));
        assert_eq!(told["type"], "boundary-displays");
        assert_eq!(told["displays"][1]["x"], 1920);
    }
}

#[cfg(test)]
mod input_order_tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn the_next_number_is_admitted_at_once() {
        let order = InputOrder::new();
        assert!(order.admit(1, Duration::from_millis(50)).await);
    }

    #[tokio::test]
    async fn a_call_waits_for_the_one_before_it() {
        let order = Arc::new(InputOrder::new());
        let waiter = {
            let order = order.clone();
            tokio::spawn(async move { order.admit(2, Duration::from_secs(2)).await })
        };
        // Not admitted while 1 is still outstanding.
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!waiter.is_finished(), "2 must not overtake 1");
        order.done(1);
        assert!(
            waiter.await.unwrap(),
            "released in order, not by the timeout"
        );
    }

    #[tokio::test]
    async fn a_gap_is_released_by_the_timeout_and_reported() {
        let order = InputOrder::new();
        // 1 never arrives. 2 must not wait forever.
        assert!(!order.admit(2, Duration::from_millis(40)).await);
        order.done(2);
        // And the advance past the gap lets 3 straight through.
        assert!(order.admit(3, Duration::from_millis(40)).await);
    }

    #[tokio::test]
    async fn a_late_duplicate_is_not_held() {
        let order = InputOrder::new();
        assert!(order.admit(1, Duration::from_millis(40)).await);
        order.done(1);
        assert!(order.admit(1, Duration::from_millis(40)).await);
    }

    #[tokio::test]
    async fn the_guard_releases_on_an_early_exit() {
        let order = Arc::new(InputOrder::new());
        {
            assert!(order.admit(1, Duration::from_millis(40)).await);
            let _done = InputOrderDone {
                order: &order,
                seq: 1,
            };
            // An error return would drop the guard here.
        }
        assert!(order.admit(2, Duration::from_millis(40)).await);
    }
}

#[cfg(test)]
mod stored_credentials_tests {
    use super::*;
    use vnc_store::StoredCredentials;

    #[test]
    fn a_host_switched_to_vnc_password_only_uses_the_newer_vnc_password() {
        let stored = StoredCredentials {
            vencrypt_user: Some("alice".into()),
            vencrypt_pass: Some("old apple password".into()),
            vnc_password: Some("new vnc password".into()),
            ..Default::default()
        };
        let got = stored_credentials_for(ProtocolKind::Vnc, stored.clone(), None, true);
        assert_eq!(got.password.as_deref(), Some("new vnc password"));
        assert_eq!(got.username, None);
        let got = stored_credentials_for(ProtocolKind::Vnc, stored, None, false);
        assert_eq!(got.password.as_deref(), Some("old apple password"));
    }

    #[test]
    fn a_vnc_host_connects_with_the_saved_user_name_and_password() {
        // What the host editor writes for a Mac on Apple Screen Sharing.
        let stored = StoredCredentials {
            vencrypt_user: Some("alex".into()),
            vencrypt_pass: Some("secret".into()),
            ..Default::default()
        };
        let got = stored_credentials_for(ProtocolKind::Vnc, stored, None, false);
        assert_eq!(got.username.as_deref(), Some("alex"));
        assert_eq!(got.password.as_deref(), Some("secret"));
        assert_eq!(got.domain, None);
    }

    #[test]
    fn a_saved_user_name_pairs_with_the_plain_vnc_password_when_that_is_all_there_is() {
        // A host whose password was saved before it had a user name field:
        // the name typed later still reaches the driver beside it.
        let stored = StoredCredentials {
            vnc_password: Some("old".into()),
            vencrypt_user: Some("alex".into()),
            ..Default::default()
        };
        let got = stored_credentials_for(ProtocolKind::Vnc, stored, None, false);
        assert_eq!(got.username.as_deref(), Some("alex"));
        assert_eq!(got.password.as_deref(), Some("old"));
    }

    #[test]
    fn a_user_name_alone_is_passed_on_for_the_prompt_to_fill_in() {
        let stored = StoredCredentials {
            vencrypt_user: Some("alex".into()),
            ..Default::default()
        };
        let got = stored_credentials_for(ProtocolKind::Vnc, stored, None, false);
        assert_eq!(got.username.as_deref(), Some("alex"));
        assert_eq!(got.password, None);
    }

    #[test]
    fn a_vnc_host_never_picks_up_another_protocols_account() {
        let stored = StoredCredentials {
            vnc_password: Some("pw".into()),
            rdp_user: Some("rdp-user".into()),
            ssh_user: Some("ssh-user".into()),
            ..Default::default()
        };
        let got = stored_credentials_for(ProtocolKind::Vnc, stored, None, false);
        assert_eq!(got.username, None);
        assert_eq!(got.password.as_deref(), Some("pw"));
    }

    #[test]
    fn rdp_still_prefers_the_configured_domain() {
        let stored = StoredCredentials {
            rdp_user: Some("alice".into()),
            rdp_domain: Some("STORED".into()),
            rdp_password: Some("pw".into()),
            vencrypt_user: Some("not-me".into()),
            ..Default::default()
        };
        let got = stored_credentials_for(
            ProtocolKind::Rdp,
            stored.clone(),
            Some("CORP".into()),
            false,
        );
        assert_eq!(got.username.as_deref(), Some("alice"));
        assert_eq!(got.domain.as_deref(), Some("CORP"));
        let got = stored_credentials_for(ProtocolKind::Rdp, stored, Some(String::new()), false);
        assert_eq!(got.domain.as_deref(), Some("STORED"));
    }

    /// Issue #124. A blank saved on purpose reaches the driver as a blank,
    /// which CredSSP signs in with. Nothing saved stays nothing, which is what
    /// makes the driver ask, exactly as before.
    #[test]
    fn rdp_keeps_an_explicit_blank_password_and_nothing_saved_still_asks() {
        let blank = StoredCredentials {
            rdp_user: Some("alice".into()),
            rdp_password: Some(String::new()),
            ..Default::default()
        };
        let got = stored_credentials_for(ProtocolKind::Rdp, blank, None, false);
        assert_eq!(got.username.as_deref(), Some("alice"));
        assert_eq!(got.password.as_deref(), Some(""));

        let nothing = StoredCredentials {
            rdp_user: Some("alice".into()),
            ..Default::default()
        };
        let got = stored_credentials_for(ProtocolKind::Rdp, nothing, None, false);
        assert_eq!(got.password, None);

        // The blank survives the keychain's serialized form, and a blob
        // written before this change, which has no `rdpPassword` key, still
        // reads as nothing saved.
        let json = r#"{"rdpUser":"alice","rdpPassword":""}"#;
        let read: StoredCredentials = serde_json::from_str(json).unwrap();
        assert_eq!(read.rdp_password.as_deref(), Some(""));
        assert!(read.has_for(ProtocolKind::Rdp));
        let round = serde_json::to_string(&read).unwrap();
        let again: StoredCredentials = serde_json::from_str(&round).unwrap();
        assert_eq!(again.rdp_password.as_deref(), Some(""));
        let old: StoredCredentials = serde_json::from_str(r#"{"rdpUser":"alice"}"#).unwrap();
        assert_eq!(old.rdp_password, None);
        assert!(!old.has_for(ProtocolKind::Rdp));
    }
}

/// Issue #9: what was typed into a prompt survives a connection that failed.
#[cfg(test)]
mod credential_keeping_tests {
    use super::*;

    fn disconnected() -> SessionState {
        SessionState::Disconnected {
            reason: "the tunnel closed".into(),
            can_retry: true,
            symbol: None,
        }
    }

    /// The reported case. A Mac accepted the Apple user name and password
    /// over the tunnel, then the connection failed before the first frame.
    /// The server had already said yes, so the save happens there and does
    /// not wait for a `Connected` that never comes.
    #[test]
    fn a_vnc_password_is_proved_by_the_security_result_not_by_the_first_frame() {
        assert!(authentication_proves_the_credential(
            ProtocolKind::Vnc,
            &SessionState::Negotiating,
            Some("AppleRemoteDesktop"),
        ));
        assert!(authentication_proves_the_credential(
            ProtocolKind::Vnc,
            &SessionState::Connected,
            None,
        ));
    }

    /// Nothing before the security result proves anything, and a failure
    /// never does.
    #[test]
    fn no_other_state_proves_a_password() {
        for state in [
            SessionState::Connecting,
            SessionState::Authenticating {
                method: "VncAuth".into(),
            },
            disconnected(),
        ] {
            for protocol in [ProtocolKind::Vnc, ProtocolKind::Rdp] {
                assert!(
                    !authentication_proves_the_credential(protocol, &state, Some("nla-ntlm")),
                    "{protocol:?} in {state:?}"
                );
            }
        }
    }

    /// RDP keeps its old rule. Its `Negotiating` also follows a fallback from
    /// failed network level authentication to plain TLS, so it cannot be the
    /// proof, whatever method was announced before the fallback.
    #[test]
    fn rdp_still_waits_for_connected_after_nla() {
        assert!(!authentication_proves_the_credential(
            ProtocolKind::Rdp,
            &SessionState::Negotiating,
            Some("nla-ntlm"),
        ));
        assert!(authentication_proves_the_credential(
            ProtocolKind::Rdp,
            &SessionState::Connected,
            Some("nla-ntlm"),
        ));
        assert!(!authentication_proves_the_credential(
            ProtocolKind::Rdp,
            &SessionState::Connected,
            Some("tls"),
        ));
    }

    /// A password typed at the prompt for a host on a saved credential is
    /// kept on that host, which then stops following the saved one, or the
    /// next connect would send the saved one again (issue #98).
    #[test]
    fn a_typed_save_unlinks_a_host_from_its_saved_credential() {
        let deskvnc_cred = vnc_store::CredentialProfile {
            id: "cred-1".into(),
            name: "Office admin".into(),
            ..Default::default()
        };
        let mut host = vnc_store::HostProfile::default();
        assert!(!unlink_after_typed_save(&host, None));
        host.credential_id = Some(String::new());
        assert!(!unlink_after_typed_save(&host, None));
        host.credential_id = Some("cred-1".into());
        assert!(unlink_after_typed_save(&host, Some(&deskvnc_cred)));
        assert!(unlink_after_typed_save(&host, None));
    }

    /// A credential id that names nothing is unlinked too: the typed login
    /// is the only thing this host has to sign in with.
    #[test]
    fn a_typed_save_unlinks_a_dangling_credential_id() {
        let host = vnc_store::HostProfile {
            credential_id: Some("no-such-credential".into()),
            ..Default::default()
        };
        assert!(unlink_after_typed_save(&host, None));
    }

    /// A typed save keeps a host on a credential kept in a password manager:
    /// the typed login is saved as the host's own, and the vault item signs
    /// in next time.
    #[test]
    fn a_typed_save_keeps_a_password_manager_credential() {
        let in_vault = vnc_store::CredentialProfile {
            id: "cred-1".into(),
            name: "Front desk".into(),
            vault: Some(vnc_store::VaultRef {
                provider: "bitwarden".into(),
                item_id: "0e9a1c2e-1111-4222-8333-444455556666".into(),
                item_name: None,
            }),
            ..Default::default()
        };
        let host = vnc_store::HostProfile {
            credential_id: Some("cred-1".into()),
            ..Default::default()
        };
        assert!(!unlink_after_typed_save(&host, Some(&in_vault)));
    }

    fn stored() -> vnc_store::StoredCredentials {
        let mut s = vnc_store::StoredCredentials::default();
        s.set_vnc_credential(Some("mac-user"), "mac-pass");
        s.set_rdp_identity(Some("alice"), Some("CORP"), "rdp-pass");
        s.ssh_passphrase = Some("tunnel-pass".into());
        s
    }

    /// Reconnect after a rejected password used to skip the keychain
    /// entirely, so the prompt came back with the user name blank (or the
    /// local account's) as well as the password.
    #[test]
    fn a_reprompt_keeps_the_stored_user_name_and_drops_only_the_password() {
        let vnc = credentials_from_store(ProtocolKind::Vnc, stored(), None, false, false);
        assert_eq!(vnc.username.as_deref(), Some("mac-user"));
        assert_eq!(vnc.password, None);

        let rdp = credentials_from_store(ProtocolKind::Rdp, stored(), None, false, false);
        assert_eq!(rdp.username.as_deref(), Some("alice"));
        assert_eq!(rdp.domain.as_deref(), Some("CORP"));
        assert_eq!(rdp.password, None);
    }

    #[test]
    fn an_ordinary_connect_still_sends_the_whole_stored_credential() {
        let vnc = credentials_from_store(ProtocolKind::Vnc, stored(), None, true, false);
        assert_eq!(vnc.username.as_deref(), Some("mac-user"));
        assert_eq!(vnc.password.as_deref(), Some("mac-pass"));

        // The tunnel's own secret is a different slot and never leaks into
        // the inner login.
        let tunnel_only = vnc_store::StoredCredentials {
            ssh_passphrase: Some("tunnel-pass".into()),
            ..Default::default()
        };
        let inner = credentials_from_store(ProtocolKind::Vnc, tunnel_only, None, true, false);
        assert_eq!(inner.password, None);

        let rdp = credentials_from_store(
            ProtocolKind::Rdp,
            stored(),
            Some("SITE".into()),
            true,
            false,
        );
        assert_eq!(
            rdp.domain.as_deref(),
            Some("SITE"),
            "the configured domain wins"
        );
        assert_eq!(rdp.password.as_deref(), Some("rdp-pass"));
    }

    /// A user name typed at the prompt of an attempt that then failed comes
    /// back as the prefill of the next prompt, ahead of an older stored one.
    #[test]
    fn the_last_typed_user_name_prefills_the_next_prompt() {
        let mut creds = vnc_core::Credentials::default();
        prefill_typed_username(ProtocolKind::Vnc, &mut creds, Some("alex".into()));
        assert_eq!(creds.username.as_deref(), Some("alex"));
        assert_eq!(creds.password, None);

        let mut creds = credentials_from_store(ProtocolKind::Rdp, stored(), None, false, false);
        prefill_typed_username(ProtocolKind::Rdp, &mut creds, Some("CORP\\bob".into()));
        assert_eq!(creds.username.as_deref(), Some("CORP\\bob"));
    }

    /// Never beside a stored password: that pair was never typed together,
    /// and for RDP sending it is a bad logon against an account.
    #[test]
    fn a_typed_user_name_never_rides_with_a_stored_password() {
        let mut creds = credentials_from_store(ProtocolKind::Rdp, stored(), None, true, false);
        prefill_typed_username(ProtocolKind::Rdp, &mut creds, Some("bob".into()));
        assert_eq!(creds.username.as_deref(), Some("alice"));

        let mut ssh = vnc_core::Credentials::default();
        prefill_typed_username(ProtocolKind::Ssh, &mut ssh, Some("bob".into()));
        assert_eq!(ssh.username, None, "an SSH session is left as it was");

        let mut blank = vnc_core::Credentials::default();
        prefill_typed_username(ProtocolKind::Vnc, &mut blank, Some("  ".into()));
        assert_eq!(blank.username, None);
    }
}

/// "Add to saved hosts" on a tab: what a session may be saved with, and which
/// host it may be bound to.
#[cfg(test)]
mod save_session_as_host_tests {
    use super::*;

    /// A password made at run time: a test needs one, and none belongs in the source.
    fn typed(username: Option<&str>, remember: bool) -> UsedCredential {
        UsedCredential {
            credential: PendingCredentialSave {
                protocol: ProtocolKind::Vnc,
                username: username.map(str::to_string),
                domain: None,
                password: uuid::Uuid::new_v4().to_string(),
            },
            remember,
            proven: false,
        }
    }

    /// A password the server has not accepted is never offered, exactly as
    /// "Remember" never writes one.
    #[test]
    fn only_a_proven_credential_is_offered() {
        let used = Mutex::new(HashMap::new());
        used.lock().insert("s1".to_string(), typed(None, false));
        assert_eq!(
            credential_state_of(used.lock().get("s1")),
            SessionCredentialState::default()
        );

        mark_used_proven(&used, "s1");
        assert_eq!(
            credential_state_of(used.lock().get("s1")),
            SessionCredentialState {
                used: true,
                has_username: false,
                remembered: false
            }
        );
    }

    #[test]
    fn a_session_with_no_prompt_has_nothing_to_offer() {
        assert_eq!(credential_state_of(None), SessionCredentialState::default());
    }

    #[test]
    fn the_state_says_whether_a_user_name_came_with_it_and_whether_remember_was_ticked() {
        let mut u = typed(Some("alex"), true);
        u.proven = true;
        assert_eq!(
            credential_state_of(Some(&u)),
            SessionCredentialState {
                used: true,
                has_username: true,
                remembered: true
            }
        );
        let mut blank_name = typed(Some("  "), false);
        blank_name.proven = true;
        assert!(!credential_state_of(Some(&blank_name)).has_username);
    }

    /// A wrong password followed by the session failing is forgotten; one
    /// the server already took earlier in the session is kept.
    #[test]
    fn a_failed_attempt_forgets_only_an_unproven_credential() {
        let used = Mutex::new(HashMap::new());
        used.lock().insert("wrong".to_string(), typed(None, false));
        drop_unproven_used(&used, "wrong");
        assert!(used.lock().get("wrong").is_none());

        used.lock().insert("good".to_string(), typed(None, false));
        mark_used_proven(&used, "good");
        drop_unproven_used(&used, "good");
        assert!(used.lock().get("good").is_some_and(|u| u.proven));
    }

    #[test]
    fn marking_a_session_with_nothing_typed_is_harmless() {
        let used: Mutex<HashMap<String, UsedCredential>> = Mutex::new(HashMap::new());
        mark_used_proven(&used, "none");
        assert!(used.lock().is_empty());
    }

    /// The credential is never printed, even in a debug log of the entry.
    #[test]
    fn a_used_credential_never_prints_its_password() {
        let used = typed(Some("alex"), true);
        let printed = format!("{used:?}");
        assert!(!printed.contains(&used.credential.password), "{printed}");
    }

    #[test]
    fn concurrent_host_bindings_claim_one_connection() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(vnc_store::Store::open(Some(dir.path().to_path_buf())).unwrap());
        let host = vnc_store::HostProfile::default();
        store.save_host(&host).unwrap();
        let facts = Arc::new(Mutex::new(SessionFacts::default()));
        let one = facts.clone();
        let two = facts.clone();
        let store_one = store.clone();
        let store_two = store.clone();
        let id_one = host.id.clone();
        let id_two = host.id.clone();
        let first =
            std::thread::spawn(move || record_saved_connection(&one, &store_one, &id_one).unwrap());
        let second =
            std::thread::spawn(move || record_saved_connection(&two, &store_two, &id_two).unwrap());

        assert_ne!(first.join().unwrap(), second.join().unwrap());
        assert!(!record_saved_connection(&facts, &store, &host.id).unwrap());
        assert_eq!(store.get_host(&host.id).unwrap().unwrap().connect_count, 1);
    }

    #[test]
    fn failed_connection_record_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        let store = vnc_store::Store::open(Some(dir.path().to_path_buf())).unwrap();
        let facts = Mutex::new(SessionFacts::default());
        let host = vnc_store::HostProfile::default();

        assert!(record_saved_connection(&facts, &store, &host.id).is_err());
        assert!(!facts.lock().saved_connection_counted);
        store.save_host(&host).unwrap();
        assert!(record_saved_connection(&facts, &store, &host.id).unwrap());
        assert_eq!(store.get_host(&host.id).unwrap().unwrap().connect_count, 1);
    }

    #[test]
    fn concurrent_auto_save_and_credential_adoption_record_same_host_once() {
        use std::sync::Barrier;

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(vnc_store::Store::open(Some(dir.path().to_path_buf())).unwrap());
        let credentials = Arc::new(vnc_store::CredentialStore::new_with_file_backend(
            dir.path().to_path_buf(),
        ));
        credentials
            .unlock(&uuid::Uuid::new_v4().to_string())
            .unwrap();
        let pending = typed(None, true).credential;
        let expected_password = pending.password.clone();
        let facts = Arc::new(Mutex::new(SessionFacts::default()));
        let barrier = Arc::new(Barrier::new(2));
        let auto_store = store.clone();
        let auto_facts = facts.clone();
        let auto_barrier = barrier.clone();
        let auto = std::thread::spawn(move || {
            let profile = vnc_store::HostProfile {
                address: "box.example".into(),
                friendly_name: "Studio".into(),
                ..Default::default()
            };
            auto_barrier.wait();
            let (host, _) = auto_store.ensure_auto_host(&profile, true).unwrap();
            record_saved_connection(&auto_facts, &auto_store, &host.id).unwrap();
            host.id
        });
        let credential_store = store.clone();
        let credential_facts = facts.clone();
        let credentials_to_write = credentials.clone();
        let credential = std::thread::spawn(move || {
            barrier.wait();
            let host = credential_store
                .adopt_endpoint_for(ProtocolKind::Vnc, "box.example", 5900)
                .unwrap();
            record_saved_connection(&credential_facts, &credential_store, &host.id).unwrap();
            write_credentials(&credential_store, &credentials_to_write, &host.id, &pending);
            host.id
        });

        let auto_id = auto.join().unwrap();
        let credential_id = credential.join().unwrap();
        assert_eq!(auto_id, credential_id);
        let hosts = store.list_hosts().unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].id, credential_id);
        assert_eq!(hosts[0].friendly_name, "Studio");
        assert_eq!(hosts[0].connect_count, 1);
        assert!(hosts[0].has_password);
        assert_eq!(
            credentials
                .load(&auto_id)
                .unwrap()
                .unwrap()
                .vnc_password
                .as_deref(),
            Some(expected_password.as_str())
        );
    }

    #[test]
    fn a_session_binds_only_to_a_host_for_its_own_address_and_port() {
        let host = vnc_store::HostProfile {
            address: "Studio.Example.".to_string(),
            port: 5900,
            ..Default::default()
        };
        assert!(host_matches_session(&host, "studio.example", 5900));
        assert!(!host_matches_session(&host, "studio.example", 5901));
        assert!(!host_matches_session(&host, "other.example", 5900));
    }

    fn saved(address: &str, port: u16) -> vnc_store::HostProfile {
        vnc_store::HostProfile {
            id: "h1".to_string(),
            friendly_name: "Studio".to_string(),
            address: address.to_string(),
            port,
            ..Default::default()
        }
    }

    /// The saved host's own endpoint, however it is spelled, keeps the
    /// profile and so its stored secrets.
    #[test]
    fn a_connect_to_the_saved_address_keeps_the_saved_host() {
        for (address, port) in [
            ("studio.example", 5900),
            ("STUDIO.example.", 5900),
            ("  studio.example  ", 5900),
        ] {
            let kept = saved_host_for_dial(Some(saved("Studio.Example", 5900)), address, port);
            assert_eq!(
                kept.unwrap().map(|p| p.id).as_deref(),
                Some("h1"),
                "{address}"
            );
        }
    }

    #[test]
    fn a_connect_to_another_address_is_refused() {
        let refused = saved_host_for_dial(
            Some(saved("studio.example", 5900)),
            "elsewhere.example",
            5900,
        );
        assert!(refused.is_err());
        assert!(refused.unwrap_err().contains("Studio"));
    }

    #[test]
    fn a_connect_to_another_port_is_refused() {
        assert!(
            saved_host_for_dial(Some(saved("studio.example", 5900)), "studio.example", 5901)
                .is_err()
        );
        // An RDP host's port is its own too.
        assert!(saved_host_for_dial(Some(saved("10.0.0.5", 3389)), "10.0.0.5", 3390).is_err());
    }

    /// A Boundary machine ID is an address like any other, port 0 included.
    #[test]
    fn a_boundary_id_matches_itself() {
        let host = saved("123 456 789", 0);
        assert!(saved_host_for_dial(Some(host.clone()), "123 456 789", 0)
            .unwrap()
            .is_some());
        assert!(saved_host_for_dial(Some(host), "987 654 321", 0).is_err());
    }

    /// An IPv6 literal matches with or without its brackets, and a
    /// different literal still does not.
    #[test]
    fn an_ipv6_address_matches_with_or_without_brackets() {
        assert!(same_address("[2001:db8::1]", "2001:db8::1"));
        assert!(same_address("2001:DB8::1", "[2001:db8::1]"));
        assert!(!same_address("[2001:db8::1]", "2001:db8::2"));
        assert!(host_matches_session(&saved("[::1]", 5900), "::1", 5900));
    }

    /// Quick connect names no host, and a host deleted since its window
    /// opened has nothing left to check: both connect ad hoc.
    #[test]
    fn no_saved_host_connects_ad_hoc() {
        assert!(saved_host_for_dial(None, "anything.example", 5900)
            .unwrap()
            .is_none());
    }
}

#[cfg(test)]
mod pin_store_tests {
    use super::{approval_pin, keeps_pin_of_dialled_address, pins_from_rows};
    use vnc_core::PinScheme;
    use vnc_store::{CertPin, HostProfile, ProtocolKind, Store};
    use vnc_transport::{check_pin, display_fingerprint, format_fingerprint, PinCheck};

    /// Issue #111, the reporter's sequence, through the store and the same
    /// comparison the TLS handshake makes (`vnc_transport::check_pin`).
    ///
    /// A pin from an earlier connection sits in the store in the bare hex
    /// form older builds wrote. The server now presents another key. The
    /// person trusts the new identity, and the next connection matches.
    /// Then the host is deleted, and a connection to the same address is a
    /// first use with the usual prompt, not a changed identity.
    #[test]
    fn a_changed_rdp_key_can_be_trusted_and_a_deleted_host_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
        let (address, port) = ("192.0.2.10", 3392);
        let scheme = PinScheme::RdpTls;
        let host = HostProfile {
            friendly_name: "example prod".into(),
            address: address.into(),
            port,
            ..HostProfile::for_protocol(ProtocolKind::Rdp)
        };
        store.save_host(&host).unwrap();

        let old_key = "15".repeat(32);
        store
            .save_cert_pin(&CertPin {
                host: address.into(),
                port,
                scheme: scheme.as_str().into(),
                sha256_spki: old_key.clone(),
                subject: String::new(),
                first_trusted_at: 1,
                last_seen_at: 1,
                security_type: None,
            })
            .unwrap();
        let presented = format_fingerprint(&[0x6f; 32]);
        let dial = |store: &Store| pins_from_rows(store.list_cert_pins(address, port).unwrap());

        // Connect: a real change, reported with both keys in one form.
        let pins = dial(&store);
        let PinCheck::Changed { expected, actual } = check_pin(pins.for_scheme(scheme), &presented)
        else {
            panic!("a different key is a change");
        };
        assert_eq!(expected, display_fingerprint(&old_key));
        assert_eq!(actual, presented);
        assert!(expected.contains(':') && expected.len() == actual.len());

        // Trust new identity: what `trust_certificate` writes for a session
        // that was not redirected. The answer may come back in any form.
        assert!(!keeps_pin_of_dialled_address(false, scheme));
        store
            .save_cert_pin(&approval_pin(
                address.into(),
                port,
                scheme,
                &presented.replace(':', "").to_lowercase(),
                2,
            ))
            .unwrap();
        let stored = store
            .get_cert_pin(address, port, scheme.as_str())
            .unwrap()
            .expect("the approval was stored");
        assert_eq!(stored.sha256_spki, presented, "stored in the colon form");

        // Reconnect: the new key is the trusted one now.
        assert_eq!(
            check_pin(dial(&store).for_scheme(scheme), &presented),
            PinCheck::Matches
        );

        // Delete the host: the next connection starts from scratch.
        store.delete_host(&host.id).unwrap();
        assert_eq!(
            check_pin(dial(&store).for_scheme(scheme), &presented),
            PinCheck::NoPin
        );
        assert!(dial(&store).is_empty());
    }

    /// Issue #111: after a redirection the RDP key belongs to the target, so
    /// "Trust this computer" holds for the session and is not written over
    /// the dialled address's pin. Everything else is stored as before.
    #[test]
    fn only_a_redirected_rdp_key_is_kept_out_of_the_store() {
        assert!(keeps_pin_of_dialled_address(true, PinScheme::RdpTls));
        assert!(!keeps_pin_of_dialled_address(false, PinScheme::RdpTls));
        for scheme in [
            PinScheme::RdgTls,
            PinScheme::Tls,
            PinScheme::Ra2,
            PinScheme::AppleRsa,
        ] {
            assert!(!keeps_pin_of_dialled_address(true, scheme), "{scheme}");
        }
    }
}

/// Which gateway a password manager login is checked against (the review's
/// first two findings).
#[cfg(test)]
mod vault_via_tests {
    use super::*;

    fn tunnel(json: &str) -> crate::tunnel::SshTunnelSettings {
        crate::tunnel::SshTunnelSettings::parse(json)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn a_direct_connect_has_no_gateway() {
        let options = ConnectOptions::rdp("srv.example", 3389);
        assert_eq!(vault_via(&options, None).unwrap(), None);
    }

    #[test]
    fn an_ssh_tunnel_names_its_gateway_or_the_host_itself() {
        let options = ConnectOptions::vnc("srv.example", 5900);
        let named = tunnel(r#"{"enabled":true,"host":" gw.example ","port":2222}"#);
        assert_eq!(
            vault_via(&options, Some(&named)).unwrap(),
            Some(vnc_store::Via::new("gw.example", 2222))
        );
        // An empty gateway host is the VNC host, over SSH: still a gateway.
        let same = tunnel(r#"{"enabled":true}"#);
        assert_eq!(
            vault_via(&options, Some(&same)).unwrap(),
            Some(vnc_store::Via::new("srv.example", 22))
        );
    }

    #[test]
    fn every_rd_gateway_is_a_gateway_for_the_vault_login() {
        // Whatever account the gateway signs in with, it picks where the inner
        // session lands, so each kind needs an approval that names it.
        let via = Some(vnc_store::Via::new("rdg.example", 443));
        let mut options = ConnectOptions::rdp("srv.example", 3389);
        options.rdp_mut().gateway = Some(remote_core::GatewayOptions::new("rdg.example"));
        assert_eq!(vault_via(&options, None).unwrap(), via);
        let gateway = options.rdp_mut().gateway.as_mut().unwrap();
        gateway.separate_credentials = true;
        assert_eq!(vault_via(&options, None).unwrap(), via);
        let gateway = options.rdp_mut().gateway.as_mut().unwrap();
        gateway.separate_credentials = false;
        gateway.access_token = Some("cookie".into());
        assert_eq!(vault_via(&options, None).unwrap(), via);
        // A gateway with no host is no gateway.
        options.rdp_mut().gateway = Some(remote_core::GatewayOptions::new("  "));
        assert_eq!(vault_via(&options, None).unwrap(), None);
    }

    #[test]
    fn a_tunnel_and_an_rd_gateway_together_are_refused() {
        let mut options = ConnectOptions::rdp("srv.example", 3389);
        options.rdp_mut().gateway = Some(remote_core::GatewayOptions::new("rdg.example"));
        let err = vault_via(&options, Some(&tunnel(r#"{"enabled":true}"#))).unwrap_err();
        assert!(err.starts_with("password-manager-link: "), "{err}");
    }
}
