//! The session task: spawn, one attempt, the pump, and what survives a
//! reconnect (PRDRDP/12 §3.13, PRDRDP/06 §2.1).
//!
//! * [`connect`] performs one connection attempt end to end.
//! * [`cookie`] holds the auto reconnect cookie between attempts.
//! * [`redirect`] follows a Server Redirection to the machine it names.
//! * [`run_loop`] is the connected state pump.
//! * [`graphics`] decodes bitmap and pointer updates into events.
//! * [`input`] turns a [`ClientCommand`] into fast path input events.
//! * [`signal`] is the vocabulary the pump matches on.
//! * [`settings`] is the state that survives a reconnect.
//!
//! # Tasks
//!
//! One tokio task per session, spawned by [`RdpSession::spawn`], exactly as
//! `vnc_core::Session::spawn` does at
//! `crates/vnc-core/src/session/mod.rs:46`: create a bounded command channel
//! of 256, create a `CancellationToken`, build the `SessionHandle`, spawn the
//! supervisor, return the handle.
//!
//! Inside one connection attempt there are two, not one. The session task
//! owns the framer and the dispatcher; the writer task owns the write half of
//! the stream and nothing else. Neither needs to be `Sync` and neither sits
//! behind a lock, because the only state they share is the pair of byte
//! counters and the bounded channel between them, which is the whole point of
//! splitting them (PRDRDP/06 §2.1).

pub mod connect;
pub mod cookie;
pub mod graphics;
pub mod input;
pub mod redirect;
pub mod run_loop;
pub mod settings;
pub mod signal;

use std::future::Future;
use std::pin::Pin;

use remote_core::reconnect::{ConnectOnce, RetryClassify, RunOutcome};
use remote_core::{ClientCommand, ConnectOptions, ProtocolKind, SessionEvent, SessionHandle};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::connection::rdstls::RdstlsCredentials;
use crate::error::RdpError;
use crate::options::ResolvedOptions;
use crate::session::cookie::ReconnectCookie;
use crate::session::redirect::Redirection;
use crate::session::run_loop::Attempt;
use crate::session::settings::RdpSessionSettings;

/// Slots in the command channel.
///
/// The same value as the RFB path (`crates/vnc-core/src/session/mod.rs:51`),
/// so both protocols drop input under the same pressure. The shell sends
/// input with `try_send`, so a full channel drops a keystroke rather than
/// delaying it, on the reasoning that a keystroke delivered four seconds late
/// is worse than one not delivered.
pub const COMMAND_QUEUE: usize = 256;

/// An RDP session. Spawns a task that connects and runs the protocol loop.
pub struct RdpSession;

impl RdpSession {
    /// Spawn a session. Events flow out through `events`.
    ///
    /// Must be called from within a tokio runtime.
    ///
    /// Kept as an inherent constructor and called by
    /// [`crate::RdpDriver::spawn`], so the integration tests that drive a
    /// session directly do not go through the registry, which is the shape
    /// `vnc_core::Session::spawn` already has.
    pub fn spawn(
        id: String,
        options: ConnectOptions,
        events: mpsc::Sender<SessionEvent>,
    ) -> SessionHandle {
        let (commands_tx, commands_rx) = mpsc::channel(COMMAND_QUEUE);
        let cancel = CancellationToken::new();
        let handle = SessionHandle {
            id: id.clone(),
            kind: ProtocolKind::Rdp,
            commands: commands_tx,
            cancel: cancel.clone(),
        };
        tokio::spawn(supervise(id, options, events, commands_rx, cancel));
        handle
    }
}

/// What the shared supervisor needs to know about an RDP failure.
///
/// Three of the four are the inherent methods [`RdpError`] already carries
/// (`crates/rdp-core/src/error.rs:430`, `:453`, `:485`), which is why this
/// impl is a wrapper: the classification was written before the ladder that
/// consumes it (PRDRDP/06 §5.2).
impl RetryClassify for RdpError {
    fn is_cancelled(&self) -> bool {
        matches!(self, RdpError::Cancelled)
    }

    fn is_transient(&self) -> bool {
        RdpError::is_transient(self)
    }

    fn needs_user_action(&self) -> bool {
        RdpError::needs_user_action(self)
    }

    fn user_message(&self) -> String {
        RdpError::user_message(self)
    }

    fn no_answer(&self) -> bool {
        use crate::error::ConnectStage;
        match self {
            RdpError::ConnectionRefused(_) | RdpError::ResolveFailed(_) => true,
            RdpError::Timeout { stage } => {
                matches!(stage, ConnectStage::Resolving | ConnectStage::Dialling)
            }
            RdpError::Io(e) => remote_core::reconnect::io_no_answer(e),
            _ => false,
        }
    }

    fn stalled_after_answer(&self) -> bool {
        RdpError::stalled_in_sequence(self)
    }

    /// The fourth, and the reason this method exists on the trait at all.
    ///
    /// [`RdpError::symbol`] was written before anything read it
    /// (`crates/rdp-core/src/error.rs:473`), so the identifier never left the
    /// crate and the UI had only the sentence to match on. It now travels
    /// beside the sentence on `SessionState::Disconnected`.
    fn symbol(&self) -> Option<&'static str> {
        RdpError::symbol(self)
    }
}

/// One RDP connection attempt, and everything about it that survives into the
/// next one (PRDRDP/06 §5.2, which sketches this struct field for field).
///
/// This is the `ConnectOnce` implementor, and the reason the supervisor takes
/// a trait with state rather than a bare async function: something has to
/// hold the auto reconnect cookie across an attempt, and a redirection has to
/// be able to rewrite the host it dials next (MS-RDPBCGR 2.2.4, 2.2.13.1).
pub struct RdpConnect {
    /// The profile, rewritten in place by a Server Redirection.
    options: ConnectOptions,
    /// What the user changed and must not lose to a dropped connection.
    settings: RdpSessionSettings,
    /// What one attempt hands to the next.
    carry: Continuity,
}

/// What one attempt reads from the last one and writes for the next.
///
/// Each field is a reason a `ConnectOnce` implementor has to be a struct
/// rather than a bare async function (PRDRDP/02 §11.2).
#[derive(Debug, Default)]
pub struct Continuity {
    /// In: the cookie to offer, when one is stored and not stale. Out: the
    /// cookie the server minted during the attempt, or `None` when it
    /// rejected ours or the user hung up (MS-RDPBCGR 2.2.4, PRDRDP/06 §5.5).
    pub cookie: Option<ReconnectCookie>,
    /// In: the `LoadBalanceInfo` a redirection told us to present in the next
    /// X.224 Connection Request's routing token (MS-RDPBCGR 3.2.5.3.1).
    pub routing_token: Option<Vec<u8>>,
    /// Out: the redirection this attempt was told to follow
    /// (MS-RDPBCGR 2.2.13.1).
    pub redirect: Option<Redirection>,
    /// In: the credentials a redirection handed over for an RDSTLS sign in
    /// on the next connection (MS-RDPBCGR 5.4.5.3). Scoped like the routing
    /// token.
    pub rdstls: Option<RdstlsCredentials>,
    /// In and out: server keys the person approved at a trust prompt during
    /// this session. Without them an automatic reconnect dialled with the
    /// pins the session started with, met an unknown key and asked again.
    /// The shell stores an approval for the next session; this keeps it for
    /// the rest of this one, as `vnc-core` does (`remember_trust`).
    pub trusted: remote_core::CertPins,
    /// In and out: keys the person approved at the changed identity prompt,
    /// over the pin the profile started with. Unlike [`Continuity::trusted`]
    /// these do replace a pin already in the slot, because replacing it is
    /// exactly what the person agreed to.
    pub replaced: remote_core::CertPins,
    /// RDP certificate keys the machines earlier in a chain of redirections
    /// were trusted with, by pin or by the person.
    ///
    /// A redirection sends the next attempt to a different machine, so the
    /// pin of the address the person dialled no longer describes the key we
    /// will meet. Carrying it over is what produced issue #111's "server
    /// identity changed" on the first connection to a broker farm: the
    /// broker's key, approved seconds earlier, compared against the session
    /// host's. The pin is taken off and kept here instead, so a target that
    /// presents the same key (a handover on the same machine) is accepted
    /// without a question and a target with its own key is asked about as a
    /// new one.
    pub vouched: Vec<String>,
}

impl Continuity {
    /// The options an attempt dials with: the profile, plus every key
    /// approved earlier in this session in a slot the profile left empty.
    /// A pin already there is never replaced, so a key that changed between
    /// two attempts still stops as a changed identity.
    #[must_use]
    pub fn dial_options(&self, options: &ConnectOptions) -> ConnectOptions {
        let mut options = options.clone();
        for scheme in remote_core::PinScheme::ALL {
            if let Some(pin) = self.replaced.for_scheme(scheme) {
                options.cert_pins.set(scheme, Some(pin.to_owned()));
            } else if options.cert_pins.for_scheme(scheme).is_none() {
                if let Some(pin) = self.trusted.for_scheme(scheme) {
                    options.cert_pins.set(scheme, Some(pin.to_owned()));
                }
            }
        }
        options
    }

    /// Take the RDP certificate pin off before following a redirection, and
    /// remember it as vouched for (see [`Continuity::vouched`]).
    ///
    /// Only [`remote_core::PinScheme::RdpTls`]. The RD Gateway, when there is
    /// one, is the same machine before and after, so its pin stays.
    pub fn leave_for_redirect(&mut self, options: &mut ConnectOptions) {
        let scheme = remote_core::PinScheme::RdpTls;
        for pins in [
            &mut options.cert_pins,
            &mut self.trusted,
            &mut self.replaced,
        ] {
            if let Some(pin) = pins.for_scheme(scheme).map(str::to_owned) {
                let known = vnc_transport::normalize_fingerprint(&pin);
                if !self
                    .vouched
                    .iter()
                    .any(|v| vnc_transport::normalize_fingerprint(v) == known)
                {
                    self.vouched.push(pin);
                }
                pins.set(scheme, None);
            }
        }
    }

    /// Hand this attempt what the last one left for it: the routing token
    /// and the RDSTLS credentials of a redirection. Both are taken, so they
    /// are presented once and are gone from every later attempt.
    pub fn prime(&mut self, opts: &mut ResolvedOptions) {
        opts.routing_token = self.routing_token.take();
        opts.rdstls = self.rdstls.take();
    }
}

impl RdpConnect {
    /// A fresh session's state, from the host profile.
    #[must_use]
    pub fn new(options: ConnectOptions) -> Self {
        let settings = RdpSessionSettings::from_options(&options);
        Self {
            options,
            settings,
            carry: Continuity::default(),
        }
    }
}

impl ConnectOnce for RdpConnect {
    type Error = RdpError;

    fn policy(&self) -> &remote_core::ReconnectPolicy {
        &self.options.reconnect
    }

    fn run_once<'a>(
        &'a mut self,
        events: &'a mpsc::Sender<SessionEvent>,
        commands: &'a mut mpsc::Receiver<ClientCommand>,
        cancel: &'a CancellationToken,
        connected_at: &'a mut Option<std::time::Instant>,
    ) -> Pin<Box<dyn Future<Output = Result<RunOutcome, RdpError>> + Send + 'a>> {
        Box::pin(async move {
            self.settings.apply(&self.options);
            let outcome = match connect::run_once(
                &self.options,
                &mut self.settings,
                &mut self.carry,
                events,
                commands,
                cancel,
                connected_at,
            )
            .await
            {
                Ok(outcome) => outcome,
                Err(e) => return absorb_failure(&mut self.options, e),
            };
            Ok(absorb_attempt(&mut self.options, &mut self.carry, outcome))
        })
    }

    fn absorb_while_disconnected(&mut self, cmd: &ClientCommand) {
        self.settings.absorb(cmd);
    }

    fn credential_gate(&self) -> Option<remote_core::CredentialGate> {
        self.options.credential_gate.clone()
    }

    /// The host a Server Redirection wrote into the profile, so the gate
    /// checks the vault login against the machine it would be sent to.
    fn dial_target(&self) -> (&str, u16) {
        (&self.options.host, self.options.port)
    }
}

/// Turn one attempt's failure into the supervisor's input, going round again
/// at once when the failure says how to get further.
///
/// One case today. A server that closes the connection during the capability
/// exchange while the graphics pipeline is off gets one more attempt
/// with the pipeline on (issue #59: gnome-remote-desktop refuses every client
/// that does not advertise MS-RDPEGFX). The option is changed on the profile
/// this session dials with, so a later reconnect asks for the pipeline too,
/// and a second close on the new attempt is a different error that stops
/// the session in the usual way. Nothing is stored with the host.
///
/// Public for the same reason [`absorb_attempt`] is: the integration tests
/// drive the sequence against the mock themselves and take this decision
/// with the code the driver uses.
///
/// # Errors
///
/// `err` itself, whenever it is not the one case above.
pub fn absorb_failure(options: &mut ConnectOptions, err: RdpError) -> Result<RunOutcome, RdpError> {
    match err {
        RdpError::ClosedWithoutGraphicsPipeline => {
            let rdp = options.rdp_mut();
            if rdp.graphics_pipeline {
                return Err(RdpError::ClosedWithoutGraphicsPipeline);
            }
            rdp.graphics_pipeline = true;
            tracing::info!(
                "the server closed the connection during the capability exchange; \
                 asking again with the graphics pipeline"
            );
            Ok(RunOutcome::Reattempt {
                why: "the server needs the graphics pipeline".to_owned(),
            })
        }
        other => Err(other),
    }
}

/// Turn one attempt's outcome into the supervisor's, applying whatever the
/// attempt learned about where to go next.
///
/// Public because the integration tests drive the supervisor against the mock
/// server, which has no TLS, so they run the connection sequence themselves
/// and then take this decision with the same code the driver does
/// (`crates/rdp-core/tests/connect.rs`). The alternative is a second copy of
/// the redirection rules in a test, which is the copy that goes stale.
///
/// A chain of redirections is bounded by the supervisor
/// (`remote_core::reconnect::MAX_CHAINED_REATTEMPTS`), the same host
/// handover included.
#[must_use]
pub fn absorb_attempt(
    options: &mut ConnectOptions,
    carry: &mut Continuity,
    outcome: Attempt,
) -> RunOutcome {
    match carry.redirect.take() {
        Some(redirect) => {
            // The cookie belongs to the session on the machine we are
            // leaving, and offering it to the target would be a wasted round
            // trip and a rejection (PRDRDP/06 §5.5.5).
            carry.cookie = None;
            // The pin describes the machine we are leaving, not the target.
            carry.leave_for_redirect(options);
            let why = redirect.describe();
            redirect.apply(options, &mut carry.routing_token, &mut carry.rdstls);
            RunOutcome::Reattempt { why }
        }
        // A logoff and an administrative close are both deliberate, and
        // reconnecting into a session the far end just ended is a loop. A
        // dropped socket is not this: it arrives as
        // `RdpError::ConnectionClosed`, which classifies as transient and
        // does climb the ladder.
        None => {
            debug_assert!(matches!(
                outcome,
                Attempt::UserDisconnect | Attempt::ServerDisconnect { .. }
            ));
            RunOutcome::UserDisconnect
        }
    }
}

/// The supervised session task spawned by [`RdpSession::spawn`].
///
/// A wrapper around the shared ladder, which is where the retry policy now
/// lives for both protocols (PRDRDP/02 §11.2, PRDRDP/06 §5.2). Before this
/// landed, this function ran one attempt and stopped.
async fn supervise(
    id: String,
    options: ConnectOptions,
    events: mpsc::Sender<SessionEvent>,
    commands: mpsc::Receiver<ClientCommand>,
    cancel: CancellationToken,
) {
    remote_core::reconnect::supervise(id, RdpConnect::new(options), events, commands, cancel).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use remote_core::{PinScheme, SessionState};

    /// A key approved on one attempt is pinned on the next, so an automatic
    /// reconnect does not ask "first time connecting" about it again. A pin
    /// the profile already holds is left alone.
    #[test]
    fn a_key_approved_once_is_pinned_for_every_later_attempt() {
        let profile = ConnectOptions::rdp("192.0.2.5", 3389);
        let mut carry = Continuity::default();
        let mut ask = crate::connection::Ask::new();
        ask.trusted(PinScheme::RdpTls, "AA:BB".into());
        ask.pin_trusted(&mut carry.trusted);

        let next = carry.dial_options(&profile);
        assert_eq!(next.cert_pins.for_scheme(PinScheme::RdpTls), Some("AA:BB"));
        assert!(profile.cert_pins.for_scheme(PinScheme::RdpTls).is_none());

        let mut pinned = profile.clone();
        pinned
            .cert_pins
            .set(PinScheme::RdpTls, Some("11:22".into()));
        let next = carry.dial_options(&pinned);
        assert_eq!(next.cert_pins.for_scheme(PinScheme::RdpTls), Some("11:22"));
    }

    /// A broker farm reached through one forwarded port, the way the .rdp in
    /// issue #111 describes it (made up address and keys). The person trusts
    /// the broker's certificate, the broker redirects, and the next attempt
    /// meets the session host's certificate. Before the fix the broker's pin
    /// went with the session to the target and the target's key was reported
    /// as a changed identity on the very first connection.
    fn broker_redirect() -> Redirection {
        let mut packet = rdp_pdu::rdp::ServerRedirectionPacket::new(4);
        packet.target_net_address = Some("10.0.0.20".to_owned());
        packet.target_fqdn = Some("sessionhost.example".to_owned());
        Redirection::from_packet(&packet).expect("followed")
    }

    const BROKER_KEY: &str = "1A:74:9E:4D:D4:75:51:F2:83:99:E7:9D:82:59:B2:65:\
                              0C:BD:31:A6:A2:23:42:64:48:D3:03:74:8D:9B:77:62";

    #[test]
    fn a_redirection_does_not_carry_the_dialled_addresss_pin_to_the_target() {
        // Pinned in the store from an earlier session, and approved again in
        // this one: both routes used to reach the target.
        for stored in [true, false] {
            let mut options = ConnectOptions::rdp("192.0.2.10", 3392);
            let mut carry = Continuity::default();
            if stored {
                options
                    .cert_pins
                    .set(PinScheme::RdpTls, Some(BROKER_KEY.into()));
            } else {
                carry
                    .trusted
                    .set(PinScheme::RdpTls, Some(BROKER_KEY.into()));
            }
            // An RD Gateway in front is the same machine before and after.
            options
                .cert_pins
                .set(PinScheme::RdgTls, Some("AB:CD".into()));

            carry.redirect = Some(broker_redirect());
            let outcome = absorb_attempt(
                &mut options,
                &mut carry,
                Attempt::ServerDisconnect {
                    user_requested: false,
                },
            );
            assert!(matches!(outcome, RunOutcome::Reattempt { .. }));
            assert_eq!(options.host, "10.0.0.20");

            let next = carry.dial_options(&options);
            assert_eq!(
                next.cert_pins.for_scheme(PinScheme::RdpTls),
                None,
                "stored={stored}: the target's key must be judged on its own, \
                 not against the broker's pin"
            );
            assert_eq!(
                next.cert_pins.for_scheme(PinScheme::RdgTls),
                Some("AB:CD"),
                "the gateway pin stays"
            );
            assert_eq!(carry.vouched, vec![BROKER_KEY.to_owned()]);
        }
    }

    /// A handover on the same machine (GNOME Remote Login, or a farm whose
    /// target happens to share the broker's certificate) presents the key the
    /// person already trusted, and that is accepted without asking again.
    #[test]
    fn a_redirection_target_with_the_brokers_key_is_vouched_for() {
        let mut options = ConnectOptions::rdp("192.0.2.10", 3392);
        options
            .cert_pins
            .set(PinScheme::RdpTls, Some(BROKER_KEY.into()));
        let mut carry = Continuity {
            redirect: Some(broker_redirect()),
            ..Continuity::default()
        };
        let _ = absorb_attempt(
            &mut options,
            &mut carry,
            Attempt::ServerDisconnect {
                user_requested: false,
            },
        );

        let mut ask = crate::connection::Ask::new();
        ask.vouch(PinScheme::RdpTls, carry.vouched.iter().cloned());
        // Stored with or without colons, in either case.
        assert!(ask.vouches(
            PinScheme::RdpTls,
            &BROKER_KEY.replace(':', "").to_lowercase()
        ));
        assert!(!ask.vouches(PinScheme::RdpTls, "C0:FF:EE:00"));
        assert!(
            !ask.vouches(PinScheme::RdgTls, BROKER_KEY),
            "only under the scheme it was trusted for"
        );
    }

    /// A key approved at the changed identity prompt goes in over the pin the
    /// profile started with, for every later attempt of this session. An
    /// ordinary approval still never does.
    #[test]
    fn a_reviewed_change_replaces_the_profile_pin_for_later_attempts() {
        let mut profile = ConnectOptions::rdp("192.0.2.10", 3392);
        profile
            .cert_pins
            .set(PinScheme::RdpTls, Some(BROKER_KEY.into()));
        let mut carry = Continuity::default();
        let mut ask = crate::connection::Ask::new();
        ask.replaced(PinScheme::RdpTls, "C0:FF:EE".into());
        ask.pin_trusted(&mut carry.trusted);
        ask.pin_replaced(&mut carry.replaced);

        let next = carry.dial_options(&profile);
        assert_eq!(
            next.cert_pins.for_scheme(PinScheme::RdpTls),
            Some("C0:FF:EE")
        );
    }

    /// The handle carries the protocol so the shell can route a command
    /// without a parallel map, and cancelling it is what closes the session.
    #[tokio::test]
    async fn spawn_returns_a_handle_that_names_the_protocol() {
        let (events, mut rx) = mpsc::channel(64);
        // Port 1 on the loopback: nothing listens, so the attempt fails fast
        // and the task finishes rather than hanging the test.
        let mut options = ConnectOptions::rdp("127.0.0.1", 1);
        options.connect_timeout = std::time::Duration::from_millis(250);
        options.reconnect.enabled = false;

        let handle = RdpSession::spawn("s1".into(), options, events);
        assert_eq!(handle.kind, ProtocolKind::Rdp);
        assert_eq!(handle.id, "s1");

        // Every failure reaches the shell as a state change, never as a
        // return value, because the caller has already opened a window by
        // this point and needs a live event stream to put an error into.
        let mut saw_disconnect = false;
        while let Some(event) = rx.recv().await {
            if let SessionEvent::StateChanged(SessionState::Disconnected { .. }) = event {
                saw_disconnect = true;
                break;
            }
        }
        assert!(saw_disconnect, "a failed attempt has to be reported");
    }

    /// A cancelled session emits nothing and closes its event channel, which
    /// is what the shell's session reaper blocks on.
    #[tokio::test]
    async fn a_cancelled_session_closes_its_event_channel() {
        let (events, mut rx) = mpsc::channel(64);
        let mut options = ConnectOptions::rdp("127.0.0.1", 1);
        options.connect_timeout = std::time::Duration::from_secs(30);

        let handle = RdpSession::spawn("s2".into(), options, events);
        handle.shutdown();

        // The channel closes when the task drops its sender, with or without
        // a final event, and `recv` returning `None` is the signal the shell
        // waits for.
        while rx.recv().await.is_some() {}
    }
}
