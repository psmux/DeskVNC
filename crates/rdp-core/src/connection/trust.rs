//! The trust on first use gate, and the question it parks the sequence on
//! (PRDRDP/00 R13, PRDRDP/03 §5.4).
//!
//! The channel the question travels down is [`super::prompt::Prompt`], which
//! started life in this file as `TrustPrompt` and moved out when the
//! credential gate needed the same three borrows ([`super::credentials`]).
//!
//! # Why this is its own file
//!
//! The gate used to be a private `check_trust` in [`super`] that refused an
//! unknown key with a sentence, because emitting the prompt means parking the
//! connection sequence on an answer and the command channel did not reach the
//! sequence. It does now, and parking is a small state machine with its own
//! failure modes (a dismissed dialog, a dropped shell, an answer to a
//! different question), so it gets a module rather than growing
//! [`super::connect`].
//!
//! # The ordering, and why it differs from the VNC path
//!
//! The prompt completes **before** CredSSP starts. `vnc-core` holds the same
//! line for its RSA-AES and VeNCrypt keys (`CredentialSource::approve_server_key`
//! in `crates/vnc-core/src/security/prompt.rs`). For RDP the ordering is not a nicety: CredSSP hands the user's plaintext
//! password, encrypted under the session key, to whoever holds the private
//! key of the certificate we accepted (MS-CSSP 3.1.5). Accepting afterwards
//! would be accepting a fact.
//!
//! So the invariant this module holds is: **nothing that depends on the
//! server's identity leaves the client until the user has approved that
//! identity**. The TLS handshake itself has already happened, because the
//! fingerprint being shown is the one the handshake produced, and the
//! handshake carries no secret of ours.
//!
//! # A changed pin stops the connection, and then asks
//!
//! [`vnc_transport::TrustDecision::Changed`] is documented as a hard stop
//! (`crates/vnc-transport/src/lib.rs:78`), and the connection it happens on
//! still stops: the verifier aborts the handshake, so nothing is sent to a
//! key nobody approved. What changed with issue #111 is what the person sees
//! next. It used to be a dialog with the two fingerprints and a Close button,
//! which left somebody whose server had simply renewed its certificate with
//! no way forward short of finding and deleting the pin. Now
//! `crate::session::connect::establish` hands the mismatch to [`review_change`],
//! which shows the changed identity prompt (red, the old and the new key,
//! a checkbox to confirm, Cancel focused). A yes is recorded as a
//! replacement and the next socket is pinned to the new key; anything else
//! ends the attempt as before.

use remote_core::{ClientCommand, PinScheme, SessionEvent};
use tokio::sync::mpsc;
use vnc_transport::TrustDecision;

use crate::error::{RdpError, Result};

use super::prompt::Prompt;

/// Act on what the trust on first use verifier decided, asking the user when
/// there is somebody to ask.
///
/// With `prompt` as `None` an unknown key is refused rather than shown, which
/// is what a headless caller and every unit test that drives the phases
/// directly get. That is deliberately the same behaviour this gate had before
/// the prompt existed: no path in this module can approve a key without an
/// explicit answer.
///
/// # Errors
///
/// * [`RdpError::CertificateMismatch`] for a changed pin, which is never auto
///   retried.
/// * [`RdpError::CertificateUntrusted`] for a key with no pin and no prompt,
///   for a dismissed prompt, and for an answer that names a different key.
/// * [`RdpError::Cancelled`] when the session is torn down while the dialog
///   is open.
pub async fn approve(
    trust: &TrustDecision,
    events: &mpsc::Sender<SessionEvent>,
    prompt: Option<Prompt<'_>>,
) -> Result<()> {
    approve_as(trust, PinScheme::RdpTls, events, prompt).await
}

/// [`approve`] for a key pinned under `scheme`.
///
/// The RD Gateway's certificate goes through here as
/// [`PinScheme::RdgTls`]: it is a different machine's key, approved in a
/// prompt of its own, and an answer for one must not approve the other.
///
/// # Errors
///
/// As [`approve`].
pub async fn approve_as(
    trust: &TrustDecision,
    scheme: PinScheme,
    events: &mpsc::Sender<SessionEvent>,
    prompt: Option<Prompt<'_>>,
) -> Result<()> {
    match trust {
        TrustDecision::VerifiedByCa | TrustDecision::PinnedMatch => Ok(()),
        TrustDecision::Changed { expected, actual } => Err(RdpError::CertificateMismatch {
            expected: expected.clone(),
            actual: actual.clone(),
        }),
        TrustDecision::Unknown {
            fingerprint,
            subject,
            certificate,
        } => {
            let Some(prompt) = prompt else {
                return Err(RdpError::CertificateUntrusted(format!(
                    "{fingerprint} has not been approved and there is nobody to ask"
                )));
            };
            ask(
                fingerprint,
                subject,
                certificate.as_ref(),
                scheme,
                events,
                prompt,
            )
            .await
        }
    }
}

/// Emit the prompt and pump the command channel until it is answered.
///
/// The pin is looked up under [`PinScheme::RdpTls`]
/// (`crate::transport::upgrade_tls`), so the answer is stored against the RDP
/// key rather than against the VeNCrypt one for the same host (PRDRDP/02
/// §2.1). The scheme travels out on the prompt and has to come back unchanged
/// on the answer; an answer naming another scheme belongs to another dialog
/// and is refused rather than applied to this key.
async fn ask(
    fingerprint: &str,
    subject: &str,
    certificate: Option<&vnc_transport::CertificateDigests>,
    asked_scheme: PinScheme,
    events: &mpsc::Sender<SessionEvent>,
    prompt: Prompt<'_>,
) -> Result<()> {
    // A machine a redirection sent us to, presenting the very key the user
    // already trusted for the machine that sent us. Same private key, same
    // holder: asking again would only teach people to click through.
    if prompt.ask.vouches(asked_scheme, fingerprint) {
        tracing::info!(
            %fingerprint,
            scheme = %asked_scheme,
            "the redirection target presents a key already trusted in this session"
        );
        prompt.ask.trusted(asked_scheme, fingerprint.to_owned());
        return Ok(());
    }
    tracing::info!(
        %fingerprint,
        scheme = %asked_scheme,
        "asking the user to approve an unpinned server key"
    );
    remote_core::emit(
        events,
        SessionEvent::CertificatePrompt {
            fingerprint: fingerprint.to_owned(),
            subject: subject.to_owned(),
            // The changed case comes through `review_change` instead.
            is_change: false,
            scheme: asked_scheme,
            certificate: certificate.cloned(),
            previous: None,
        },
    )
    .await?;

    let Prompt {
        commands,
        cancel,
        ask: chain,
    } = prompt;
    wait_for_answer(fingerprint, asked_scheme, commands, cancel).await?;
    // A retry after a refused password reconnects and meets this key again;
    // it was approved a moment ago and is not asked about twice
    // (`crate::session::connect::establish`).
    chain.trusted(asked_scheme, fingerprint.to_owned());
    Ok(())
}

/// Show the changed identity prompt for a key that does not match its pin,
/// and record the new key as a replacement if the person accepts it.
///
/// The connection that met the key is already closed (the verifier aborted
/// the handshake), so on `Ok` the caller dials again, and
/// [`super::Ask::pin_trusted`] puts the new key in over the old pin.
///
/// Both fingerprints are put in the colon form
/// (`vnc_transport::display_fingerprint`) whatever form the pin was stored
/// in, and both go to the dialog: the new key as the one being answered, the
/// old one as `previous`, so the person can see what they trusted before
/// beside what the server presents now (issue #111). Only the new key can be
/// approved.
///
/// # Errors
///
/// [`RdpError::CertificateMismatch`] again when there is nobody to ask or
/// this chain has already asked [`super::credentials::MAX_CHANGE_PROMPTS`]
/// times, [`RdpError::CertificateUntrusted`] when the person cancels, and
/// [`RdpError::Cancelled`] when the window goes away.
pub async fn review_change(
    expected: &str,
    actual: &str,
    scheme: PinScheme,
    events: &mpsc::Sender<SessionEvent>,
    prompt: Option<Prompt<'_>>,
) -> Result<()> {
    let mismatch = || RdpError::CertificateMismatch {
        expected: expected.to_owned(),
        actual: actual.to_owned(),
    };
    let Some(prompt) = prompt else {
        return Err(mismatch());
    };
    let Prompt {
        commands,
        cancel,
        ask: chain,
    } = prompt;
    if !chain.may_review_change() {
        return Err(mismatch());
    }
    let actual = vnc_transport::display_fingerprint(actual);
    tracing::warn!(
        %expected,
        %actual,
        %scheme,
        "the server key does not match its pin; asking the user to review the new one"
    );
    remote_core::emit(
        events,
        SessionEvent::CertificatePrompt {
            fingerprint: actual.clone(),
            subject: String::new(),
            is_change: true,
            scheme,
            certificate: None,
            previous: Some(vnc_transport::display_fingerprint(expected)),
        },
    )
    .await?;
    wait_for_answer(&actual, scheme, commands, cancel).await?;
    chain.replaced(scheme, actual);
    Ok(())
}

/// Pump the command channel until the open trust dialog is answered.
async fn wait_for_answer(
    fingerprint: &str,
    asked_scheme: PinScheme,
    commands: &mut mpsc::Receiver<ClientCommand>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    loop {
        let cmd = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(RdpError::Cancelled),
            cmd = commands.recv() => cmd,
        };
        match cmd {
            // The shell dropped the handle: nobody can answer and nobody is
            // waiting for the answer either.
            None => return Err(RdpError::Cancelled),
            Some(ClientCommand::TrustCertificate {
                fingerprint: answered,
                scheme,
                permanent,
            }) => {
                decide(fingerprint, &answered, asked_scheme, scheme, permanent)?;
                return Ok(());
            }
            // The dialog's cancel button, and the disconnect that a user who
            // closes the window instead produces. Both mean the same thing:
            // the key was not approved, so nothing more may be sent.
            Some(ClientCommand::CancelCredentials) | Some(ClientCommand::Disconnect) => {
                return Err(RdpError::CertificateUntrusted(format!(
                    "{fingerprint} was not approved"
                )));
            }
            // Input, quality and clipboard commands can arrive while the
            // dialog is open because the shell has a window by now. There is
            // no session to apply them to, and holding them would replay a
            // burst of stale pointer motion the moment the session starts.
            Some(other) => {
                tracing::trace!(?other, "a command arrived while the trust prompt was open");
            }
        }
    }
}

/// Check an answer against the question, then act on it.
///
/// Two properties, and both are the reason this is a function rather than
/// three lines inside the loop:
///
/// 1. The fingerprint has to match the one we showed. A stale answer to an
///    earlier dialog, or an answer for a different session multiplexed onto
///    the same shell, must not approve this key.
/// 2. The scheme has to be the one we asked under. `PinScheme::Tls` for the
///    same host is the VeNCrypt certificate, and one protocol's approval may
///    not vouch for another's (PRDRDP/02 §2.1).
///
/// `permanent` is the "remember this" checkbox. This crate never writes it
/// anywhere: the shell owns the pin store and persists the answer itself
/// (`src-tauri/src/commands/session.rs:994`), and the session's only job is
/// to stop blocking. It is read here so the trace records what the user
/// chose.
fn decide(
    asked: &str,
    answered: &str,
    asked_scheme: PinScheme,
    scheme: PinScheme,
    permanent: bool,
) -> Result<()> {
    if scheme != asked_scheme {
        return Err(RdpError::CertificateUntrusted(format!(
            "the approval named the {} key and this prompt was for the {} key",
            scheme.as_str(),
            asked_scheme.as_str()
        )));
    }
    if !same_key(asked, answered) {
        return Err(RdpError::CertificateUntrusted(
            "the approval named a different key from the one that was shown".to_owned(),
        ));
    }
    tracing::info!(permanent, scheme = %asked_scheme, "the user approved the server key");
    Ok(())
}

/// Compare two fingerprints the way a user pasting one would want.
///
/// `vnc_transport::normalize_fingerprint` strips separators and uppercases
/// (`crates/vnc-transport/src/lib.rs:94`), which is exactly the comparison the
/// pin store already makes, so an answer that round tripped through a UI that
/// dropped the colons still matches.
fn same_key(a: &str, b: &str) -> bool {
    vnc_transport::normalize_fingerprint(a) == vnc_transport::normalize_fingerprint(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::credentials::Ask;
    use tokio_util::sync::CancellationToken;

    fn unknown() -> TrustDecision {
        TrustDecision::Unknown {
            fingerprint: "AA:BB:CC".into(),
            subject: "CN=host".into(),
            certificate: None,
        }
    }

    /// A verified or pinned key never reaches the prompt, and a changed one
    /// is a hard stop that is never auto retried.
    #[tokio::test]
    async fn the_gate_passes_a_known_key_and_stops_on_a_changed_one() {
        let (events, _rx) = mpsc::channel(8);
        assert!(approve(&TrustDecision::VerifiedByCa, &events, None)
            .await
            .is_ok());
        assert!(approve(&TrustDecision::PinnedMatch, &events, None)
            .await
            .is_ok());

        let err = approve(
            &TrustDecision::Changed {
                expected: "AA".into(),
                actual: "BB".into(),
            },
            &events,
            None,
        )
        .await
        .expect_err("changed");
        assert!(matches!(err, RdpError::CertificateMismatch { .. }));
        assert!(err.needs_user_action());
        assert!(!err.is_transient());
    }

    /// Issue #111. A key that does not match its pin used to end in a dialog
    /// with a Close button and nothing else. Now the person is shown the new
    /// key in the changed identity dialog, and accepting it pins the new key
    /// over the old one for the next socket.
    #[tokio::test]
    async fn a_changed_key_is_shown_for_review_and_replaces_the_pin_when_accepted() {
        let (events, mut rx) = mpsc::channel(8);
        let (tx, mut commands) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        let answerer = tokio::spawn(async move {
            match rx.recv().await.expect("a prompt") {
                SessionEvent::CertificatePrompt {
                    fingerprint,
                    is_change,
                    scheme,
                    previous,
                    ..
                } => {
                    assert_eq!(fingerprint, "C0:FF:EE");
                    // The old pin was stored as bare hex, the way 0.36.11
                    // printed it. The dialog gets it in the same colon form
                    // as the new key, so the two read as the same kind of
                    // value.
                    assert_eq!(previous.as_deref(), Some("AA:BB:CC"));
                    assert!(is_change, "shown as a change, not as a first visit");
                    assert_eq!(scheme, PinScheme::RdpTls);
                    tx.send(ClientCommand::TrustCertificate {
                        fingerprint,
                        permanent: true,
                        scheme,
                    })
                    .await
                    .expect("send");
                }
                other => panic!("expected a certificate prompt, got {other:?}"),
            }
        });

        let mut chain = Ask::new();
        review_change(
            "aabbcc",
            "C0:FF:EE",
            PinScheme::RdpTls,
            &events,
            Some(Prompt {
                commands: &mut commands,
                cancel: &cancel,
                ask: &mut chain,
            }),
        )
        .await
        .expect("accepted");
        answerer.await.expect("answerer");

        let mut pins = remote_core::CertPins::one(PinScheme::RdpTls, "AA:BB:CC");
        chain.pin_trusted(&mut pins);
        assert_eq!(pins.for_scheme(PinScheme::RdpTls), Some("C0:FF:EE"));
    }

    /// Cancel still ends it, and with nobody to ask, or once the chain has
    /// asked as often as it may, the change is the hard stop it always was.
    #[tokio::test]
    async fn a_changed_key_stays_a_stop_when_declined_or_unanswerable() {
        let (events, mut rx) = mpsc::channel(8);
        let err = review_change("AA", "BB", PinScheme::RdpTls, &events, None)
            .await
            .expect_err("nobody to ask");
        assert!(matches!(err, RdpError::CertificateMismatch { .. }), "{err}");

        let (tx, mut commands) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        tx.send(ClientCommand::CancelCredentials)
            .await
            .expect("send");
        let mut chain = Ask::new();
        let err = review_change(
            "AA",
            "BB",
            PinScheme::RdpTls,
            &events,
            Some(Prompt {
                commands: &mut commands,
                cancel: &cancel,
                ask: &mut chain,
            }),
        )
        .await
        .expect_err("declined");
        assert!(matches!(err, RdpError::CertificateUntrusted(_)), "{err}");
        assert!(matches!(
            rx.recv().await,
            Some(SessionEvent::CertificatePrompt {
                is_change: true,
                ..
            })
        ));
        let mut pins = remote_core::CertPins::one(PinScheme::RdpTls, "AA");
        chain.pin_trusted(&mut pins);
        assert_eq!(
            pins.for_scheme(PinScheme::RdpTls),
            Some("AA"),
            "nothing replaced"
        );

        // Spend the rest of the budget, then the next change is not asked about.
        while chain.may_review_change() {}
        let err = review_change(
            "AA",
            "BB",
            PinScheme::RdpTls,
            &events,
            Some(Prompt {
                commands: &mut commands,
                cancel: &cancel,
                ask: &mut chain,
            }),
        )
        .await
        .expect_err("out of prompts");
        assert!(matches!(err, RdpError::CertificateMismatch { .. }), "{err}");
    }

    /// A redirection target presenting a key already trusted for the machine
    /// that sent us there is approved without a dialog.
    #[tokio::test]
    async fn a_vouched_key_is_approved_without_a_prompt() {
        let (events, mut rx) = mpsc::channel(8);
        let (_tx, mut commands) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        let mut chain = Ask::new();
        chain.vouch(PinScheme::RdpTls, ["aabbcc".to_owned()]);
        approve(
            &unknown(),
            &events,
            Some(Prompt {
                commands: &mut commands,
                cancel: &cancel,
                ask: &mut chain,
            }),
        )
        .await
        .expect("vouched for");
        assert!(rx.try_recv().is_err(), "no dialog was shown");
        let mut pins = remote_core::CertPins::default();
        chain.pin_trusted(&mut pins);
        assert_eq!(pins.for_scheme(PinScheme::RdpTls), Some("AA:BB:CC"));
    }

    /// Headless, and every unit test that drives the phases directly: the
    /// behaviour the gate had before the prompt existed is still what happens
    /// when there is nobody to ask.
    #[tokio::test]
    async fn without_a_prompt_an_unknown_key_is_still_refused() {
        let (events, _rx) = mpsc::channel(8);
        let err = approve(&unknown(), &events, None)
            .await
            .expect_err("unknown");
        assert!(err.to_string().contains("AA:BB:CC"), "{err}");
        assert!(err.needs_user_action());
    }

    /// The whole point of the module: the prompt reaches the shell carrying
    /// the RDP pin scheme, and an approval that names the same key lets the
    /// sequence continue.
    #[tokio::test]
    async fn an_approved_key_lets_the_sequence_continue() {
        let (events, mut rx) = mpsc::channel(8);
        let (tx, mut commands) = mpsc::channel(8);
        let cancel = CancellationToken::new();

        let answerer = tokio::spawn(async move {
            match rx.recv().await.expect("a prompt") {
                SessionEvent::CertificatePrompt {
                    fingerprint,
                    subject,
                    is_change,
                    scheme,
                    ..
                } => {
                    assert_eq!(fingerprint, "AA:BB:CC");
                    assert_eq!(subject, "CN=host");
                    assert!(!is_change);
                    assert_eq!(scheme, PinScheme::RdpTls);
                    tx.send(ClientCommand::TrustCertificate {
                        // Round tripped through a UI that dropped the
                        // separators, which still names the same key.
                        fingerprint: "aabbcc".into(),
                        permanent: true,
                        scheme,
                    })
                    .await
                    .expect("send");
                }
                other => panic!("expected a certificate prompt, got {other:?}"),
            }
        });

        let mut chain = Ask::new();
        approve(
            &unknown(),
            &events,
            Some(Prompt {
                commands: &mut commands,
                cancel: &cancel,
                ask: &mut chain,
            }),
        )
        .await
        .expect("approved");
        answerer.await.expect("answerer");

        // The retry after a refused password dials with these pins, so the
        // certificate the user just approved is not asked about again.
        let mut pins = remote_core::CertPins::default();
        chain.pin_trusted(&mut pins);
        assert_eq!(pins.for_scheme(PinScheme::RdpTls), Some("AA:BB:CC"));
        // A pin already in the slot is never replaced from here, so a key
        // that changes between attempts is still a changed identity.
        let mut held = remote_core::CertPins::one(PinScheme::RdpTls, "11:22");
        chain.pin_trusted(&mut held);
        assert_eq!(held.for_scheme(PinScheme::RdpTls), Some("11:22"));
    }

    /// Dismissing the dialog stops the attempt, and stops it as "the user has
    /// to do something" rather than as a transient failure a backoff ladder
    /// would retry into the same dialog.
    #[tokio::test]
    async fn a_dismissed_prompt_refuses_the_key() {
        for answer in [ClientCommand::CancelCredentials, ClientCommand::Disconnect] {
            let (events, mut rx) = mpsc::channel(8);
            let (tx, mut commands) = mpsc::channel(8);
            let cancel = CancellationToken::new();
            tokio::spawn(async move {
                rx.recv().await;
                let _ = tx.send(answer).await;
                // Keep the receiver alive so the refusal comes from the
                // answer and not from a closed channel.
                std::future::pending::<()>().await;
            });
            let err = approve(
                &unknown(),
                &events,
                Some(Prompt {
                    commands: &mut commands,
                    cancel: &cancel,
                    ask: &mut Ask::new(),
                }),
            )
            .await
            .expect_err("dismissed");
            assert!(matches!(err, RdpError::CertificateUntrusted(_)), "{err}");
            assert!(err.needs_user_action());
        }
    }

    /// An answer that names another key, or the same key under another
    /// scheme, is not an approval of this one. A VeNCrypt certificate
    /// approved for port 5900 must not vouch for whatever is on 3389.
    #[tokio::test]
    async fn an_answer_to_a_different_question_does_not_approve_this_key() {
        let rdp = PinScheme::RdpTls;
        assert!(decide("AA:BB", "AA:BB", rdp, rdp, false).is_ok());

        let err = decide("AA:BB", "AA:BB", rdp, PinScheme::Tls, false).expect_err("wrong scheme");
        assert!(err.to_string().contains("rdp-tls"), "{err}");

        let err = decide("AA:BB", "CC:DD", rdp, rdp, true).expect_err("wrong key");
        assert!(err.to_string().contains("different key"), "{err}");
    }

    /// The gateway's key is asked about under its own scheme, and an answer
    /// that approves the RDP server's key does not approve the gateway's.
    #[test]
    fn the_gateway_key_is_approved_only_under_its_own_scheme() {
        let rdg = PinScheme::RdgTls;
        assert!(decide("AA:BB", "AA:BB", rdg, rdg, true).is_ok());
        let err = decide("AA:BB", "AA:BB", rdg, PinScheme::RdpTls, true).expect_err("rdp answer");
        assert!(err.to_string().contains("rdg-tls"), "{err}");
    }

    /// A shell that goes away with the dialog open must not hold the attempt
    /// open forever, and neither must a cancelled session.
    #[tokio::test]
    async fn a_teardown_while_the_dialog_is_open_ends_the_attempt() {
        let (events, _rx) = mpsc::channel(8);

        let (tx, mut commands) = mpsc::channel(8);
        drop(tx);
        let cancel = CancellationToken::new();
        let err = approve(
            &unknown(),
            &events,
            Some(Prompt {
                commands: &mut commands,
                cancel: &cancel,
                ask: &mut Ask::new(),
            }),
        )
        .await
        .expect_err("the shell is gone");
        assert!(matches!(err, RdpError::Cancelled));

        let (_tx, mut commands) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = approve(
            &unknown(),
            &events,
            Some(Prompt {
                commands: &mut commands,
                cancel: &cancel,
                ask: &mut Ask::new(),
            }),
        )
        .await
        .expect_err("cancelled");
        assert!(matches!(err, RdpError::Cancelled));
    }

    /// Input arriving while the dialog is open is dropped rather than
    /// queued: there is no session to apply it to, and replaying a burst of
    /// stale pointer motion the moment one exists is worse than losing it.
    #[tokio::test]
    async fn commands_that_are_not_an_answer_are_dropped_and_the_wait_continues() {
        let (events, mut rx) = mpsc::channel(8);
        let (tx, mut commands) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        tokio::spawn(async move {
            rx.recv().await;
            tx.send(ClientCommand::Pointer {
                x: 1,
                y: 2,
                button_mask: 0,
            })
            .await
            .expect("send");
            tx.send(ClientCommand::SetViewOnly(true))
                .await
                .expect("send");
            tx.send(ClientCommand::TrustCertificate {
                fingerprint: "AA:BB:CC".into(),
                permanent: false,
                scheme: PinScheme::RdpTls,
            })
            .await
            .expect("send");
        });
        approve(
            &unknown(),
            &events,
            Some(Prompt {
                commands: &mut commands,
                cancel: &cancel,
                ask: &mut Ask::new(),
            }),
        )
        .await
        .expect("approved after the noise");
    }
}
