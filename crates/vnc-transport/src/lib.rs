//! # vnc-transport
//!
//! Byte-stream transports for DeskVNCViewer: plain TCP, and TLS (for VeNCrypt
//! X509 subtypes) with trust-on-first-use certificate pinning.
//!
//! SSH tunnelling for the RFB connection does not live here either, it would
//! drag an SSH stack into every consumer, but it plugs in through
//! [`StreamConnector`]: `vnc-files` owns the SSH connection (it already speaks
//! SSH for SFTP) and hands the protocol layer an opened channel as a
//! [`BoxedStream`].
//!
//! The core protocol code is generic over [`Stream`], so upgrading a plain TCP
//! connection to TLS mid-handshake (as VeNCrypt requires) is transparent.

// This crate parses bytes controlled by a remote peer. Memory safety here is
// enforced by the compiler rather than by review.
#![forbid(unsafe_code)]

use std::pin::Pin;
use tokio::io::{AsyncRead, AsyncWrite};

pub mod tcp;
pub mod tls;
#[cfg(feature = "legacy-tls")]
pub mod tls_legacy;

// The TLS handshake's result type and the backend selector are re-exported at
// the crate root because both are part of this crate's contract with
// `rdp-core` rather than details of the rustls module (PRDRDP/03 §4.7.1,
// PRDRDP/12 §3.8).
pub use tls::{TlsBackend, TlsUpgrade};

/// Any bidirectional byte stream a VNC session can run over.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Boxed stream, used where the concrete transport varies at runtime.
pub type BoxedStream = Pin<Box<dyn Stream>>;

/// A boxed connect future, the shape [`StreamConnector`] implementations
/// return (object-safe async without an `async_trait` dependency).
pub type ConnectFuture<'a> =
    Pin<Box<dyn std::future::Future<Output = Result<BoxedStream>> + Send + 'a>>;

/// An alternative way of opening the byte stream a VNC session runs over.
///
/// The session core dials plain TCP itself; anything else, today an SSH
/// tunnel, is injected as one of these. `host`/`port` are the VNC endpoint
/// *as the connector should interpret it*: for an SSH tunnel that means the
/// address is resolved by the remote SSH server, which is the whole point,
/// `localhost:5900` names the loopback of the tunnelled machine, not ours.
///
/// Called once per connection attempt, so the auto-reconnect supervisor
/// exercises it again after a drop; implementations must be prepared to
/// re-establish whatever carrier they run over. `timeout` is the session's
/// connect budget for the whole attempt.
pub trait StreamConnector: Send + Sync {
    fn connect(&self, host: &str, port: u16, timeout: std::time::Duration) -> ConnectFuture<'_>;

    /// Short, secret-free label for logs and the `Connecting` state.
    fn describe(&self) -> String {
        "custom transport".to_string()
    }
}

/// Outcome of verifying a server certificate against the TOFU store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustDecision {
    /// Chains to a system root and the hostname matches.
    VerifiedByCa,
    /// Fingerprint matches the stored pin.
    PinnedMatch,
    /// No pin stored yet, the UI must prompt the user.
    Unknown {
        fingerprint: String,
        subject: String,
        /// The digests of the whole certificate, when the key came in one.
        /// Shown beside `fingerprint` so a person can match what an admin
        /// reads off the server; the pin is still `fingerprint`.
        certificate: Option<CertificateDigests>,
    },
    /// Pin exists but differs. HARD STOP (PRD/10 §4.3).
    Changed { expected: String, actual: String },
}

/// The two digests of a whole X.509 certificate that people can actually
/// look up on the server, both in the colon separated form of
/// [`format_fingerprint`].
///
/// The pin is the SHA-256 of the public key, which no Windows dialog shows.
/// Windows shows the certificate's SHA-1 as its "Thumbprint" (certlm.msc,
/// `Get-ChildItem Cert:`, the Remote Desktop certificate dialog), and the
/// certificate's SHA-256 is what most other tools print. Neither is pinned:
/// they are for matching by eye only.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CertificateDigests {
    /// SHA-1 over the DER certificate, which Windows calls the thumbprint.
    pub thumbprint: String,
    /// SHA-256 over the DER certificate.
    pub sha256: String,
}

impl CertificateDigests {
    /// Digests of `der`, the certificate exactly as the server sent it.
    pub fn of(der: &[u8]) -> Self {
        use sha1::Digest as _;
        Self {
            thumbprint: format_fingerprint(&sha1::Sha1::digest(der)),
            sha256: format_fingerprint(&sha2::Sha256::digest(der)),
        }
    }
}

/// SHA-256 fingerprint of a certificate's SubjectPublicKeyInfo, hex encoded
/// with colons, the form shown to users.
pub fn format_fingerprint(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Normalise a user- or database-supplied fingerprint for comparison:
/// strip separators, uppercase.
pub fn normalize_fingerprint(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_uppercase())
        .collect()
}

/// Any stored or typed fingerprint in the one form people are shown:
/// uppercase hex pairs joined by colons, the same as [`format_fingerprint`].
///
/// A pin can reach the database without its colons (an older build, a pasted
/// value, an answer that came back through a UI that dropped them), and the
/// comparison never cares. The message that reports a changed key did care,
/// because it printed the stored pin in whatever form it was normalised to
/// and the new key in colon form. Two 64 digit strings in two shapes read as
/// two kinds of value, which is what issue #111 looked like. Anything that is
/// not an even run of hex digits is returned normalised and otherwise as is.
pub fn display_fingerprint(s: &str) -> String {
    let bare = normalize_fingerprint(s);
    if bare.is_empty()
        || !bare.len().is_multiple_of(2)
        || !bare.chars().all(|c| c.is_ascii_hexdigit())
    {
        return bare;
    }
    bare.as_bytes()
        .chunks(2)
        .map(|pair| std::str::from_utf8(pair).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(":")
}

/// How a presented key compares with the pin stored for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinCheck {
    /// Nothing stored (or only an empty string): first use.
    NoPin,
    /// The stored pin names the presented key.
    Matches,
    /// The stored pin names some other key. Both values are in the colon
    /// form of [`display_fingerprint`], so they can be shown side by side.
    Changed { expected: String, actual: String },
}

/// Compare a stored pin with the fingerprint of the key a server presented.
///
/// The one comparison every TLS backend makes (`tls::decide_certificate`),
/// public so the shell can test what it stores against what the handshake
/// will check. Case and separators never matter: a pin written as bare
/// upper case hex by an older build, as colon pairs, or in lower case all
/// name the same key.
pub fn check_pin(pin: Option<&str>, presented: &str) -> PinCheck {
    let Some(expected) = pin.map(normalize_fingerprint).filter(|p| !p.is_empty()) else {
        return PinCheck::NoPin;
    };
    if expected == normalize_fingerprint(presented) {
        PinCheck::Matches
    } else {
        PinCheck::Changed {
            expected: display_fingerprint(&expected),
            actual: display_fingerprint(presented),
        }
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Transport-level failures. `vnc-core` converts these into `VncError`.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("connection timed out")]
    Timeout,

    #[error("connection refused by {0}")]
    Refused(String),

    #[error("dns resolution failed for {0}")]
    Resolve(String),

    #[error("tls error: {0}")]
    Tls(String),

    /// The peer presented a different key than the stored pin. Never retried.
    #[error("server identity changed: expected {expected}, got {actual}")]
    CertificateMismatch { expected: String, actual: String },
}

pub type Result<T> = std::result::Result<T, TransportError>;

impl From<TransportError> for std::io::Error {
    fn from(e: TransportError) -> Self {
        match e {
            TransportError::Io(e) => e,
            TransportError::Timeout => {
                std::io::Error::new(std::io::ErrorKind::TimedOut, e.to_string())
            }
            TransportError::Refused(_) => {
                std::io::Error::new(std::io::ErrorKind::ConnectionRefused, e.to_string())
            }
            other => std::io::Error::other(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_formatting() {
        assert_eq!(format_fingerprint(&[0xde, 0xad, 0xbe, 0xef]), "DE:AD:BE:EF");
    }

    /// The stored pin and the presented key are shown in the same form
    /// whatever form the pin was stored in (issue #111).
    #[test]
    fn a_stored_pin_is_displayed_like_a_presented_key() {
        let raw = [0xde, 0xad, 0xbe, 0xef];
        let shown = format_fingerprint(&raw);
        assert_eq!(display_fingerprint("DEADBEEF"), shown);
        assert_eq!(display_fingerprint("deadbeef"), shown);
        assert_eq!(display_fingerprint("de:ad:be:ef"), shown);
        assert_eq!(display_fingerprint(&shown), shown);
        // Not a hex string: left alone apart from normalising.
        assert_eq!(display_fingerprint("abc"), "ABC");
        assert_eq!(display_fingerprint("xyz1"), "XYZ1");
        assert_eq!(display_fingerprint(""), "");
    }

    /// Issue #111: 0.36.11 printed the stored pin as bare upper case hex and
    /// the new key as colon pairs. The comparison never cared about the
    /// form, only the value, and a real change is still a change.
    #[test]
    fn a_pin_is_compared_by_value_whatever_its_form() {
        let key = "6F:52:8D:E0";
        for stored in ["6F528DE0", "6f528de0", "6f:52:8d:e0", " 6F:52:8D:E0 ", key] {
            assert_eq!(check_pin(Some(stored), key), PinCheck::Matches, "{stored}");
        }
        assert_eq!(check_pin(None, key), PinCheck::NoPin);
        assert_eq!(check_pin(Some(""), key), PinCheck::NoPin);
        assert_eq!(
            check_pin(Some("151ABDCB"), key),
            PinCheck::Changed {
                expected: "15:1A:BD:CB".into(),
                actual: key.into(),
            }
        );
    }

    #[test]
    fn fingerprint_normalisation_round_trips() {
        let raw = [0xde, 0xad, 0xbe, 0xef];
        let shown = format_fingerprint(&raw);
        assert_eq!(normalize_fingerprint(&shown), "DEADBEEF");
        assert_eq!(normalize_fingerprint("de:ad:be:ef"), "DEADBEEF");
        assert_eq!(normalize_fingerprint("de ad be ef"), "DEADBEEF");
        assert_eq!(
            normalize_fingerprint(&shown),
            normalize_fingerprint("DeAdBeEf")
        );
    }

    #[test]
    fn empty_fingerprint_is_empty() {
        assert_eq!(format_fingerprint(&[]), "");
    }
}
