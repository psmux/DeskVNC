//! A look at an SSH private key before it is saved (issue #104).
//!
//! The phone takes the key as text, pasted or read from a file the person
//! picked, and keeps it in the platform vault. Whatever is wrong with it used
//! to show only at the next connect, as "the saved key" failing to decode.
//! This says straight away whether the text is a private key this app reads,
//! whether it needs its passphrase, and whether the passphrase given opens
//! it. Nothing is stored here and nothing secret goes back to the webview.

use base64::Engine;
use serde::Serialize;

use crate::tunnel::MAX_KEY;

/// `KeyCheck` in `contract.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum KeyCheck {
    /// A private key that opens with what was given. `algorithm` is the
    /// key's type as SSH names it, such as `ssh-ed25519`.
    #[serde(rename = "ok")]
    Ok { algorithm: String, encrypted: bool },
    /// The key is protected by a passphrase and none was given.
    #[serde(rename = "needs-passphrase")]
    NeedsPassphrase,
    /// The key is protected by a passphrase and the one given does not open it.
    #[serde(rename = "wrong-passphrase")]
    WrongPassphrase,
    /// The public half (a `.pub` file), which cannot sign in.
    #[serde(rename = "public-key")]
    PublicKey,
    /// Too long to be a private key.
    #[serde(rename = "too-large")]
    TooLarge,
    /// Not a private key this app reads.
    #[serde(rename = "not-a-key")]
    NotAKey,
}

/// Check `key` the way a connect will load it.
pub fn check(key: &str, passphrase: Option<&str>) -> KeyCheck {
    if key.len() > MAX_KEY {
        return KeyCheck::TooLarge;
    }
    let text = key.replace("\r\n", "\n");
    let text = text.trim();
    if looks_public(text) {
        return KeyCheck::PublicKey;
    }
    let passphrase = passphrase.filter(|p| !p.is_empty());
    let encrypted = is_encrypted(text);
    match ssh_transport::load_key_bytes(text.as_bytes(), passphrase) {
        Ok(k) => KeyCheck::Ok {
            algorithm: k.algorithm().as_str().to_string(),
            encrypted,
        },
        Err(_) if encrypted && passphrase.is_none() => KeyCheck::NeedsPassphrase,
        Err(_) if encrypted => KeyCheck::WrongPassphrase,
        Err(reason) => {
            tracing::debug!(%reason, "a key that was checked does not decode");
            KeyCheck::NotAKey
        }
    }
}

/// An OpenSSH public key line, or a PEM or RFC 4716 public key.
fn looks_public(text: &str) -> bool {
    if text.contains("PUBLIC KEY-----") || text.starts_with("---- BEGIN SSH2 PUBLIC KEY ----") {
        return true;
    }
    let first = text.split_whitespace().next().unwrap_or("");
    let one_line = !text.contains('\n');
    one_line
        && (first.starts_with("ssh-")
            || first.starts_with("ecdsa-sha2-")
            || first.starts_with("sk-ssh-")
            || first.starts_with("sk-ecdsa-"))
}

/// Whether the key text says it is protected by a passphrase.
fn is_encrypted(text: &str) -> bool {
    if text.contains("BEGIN ENCRYPTED PRIVATE KEY") || text.contains("Proc-Type: 4,ENCRYPTED") {
        return true;
    }
    if ssh_transport::ppk::is_ppk(text.as_bytes()) {
        return text
            .lines()
            .find_map(|l| l.strip_prefix("Encryption:"))
            .is_some_and(|v| v.trim() != "none");
    }
    openssh_cipher(text).is_some_and(|c| c != "none")
}

/// The cipher name inside an OpenSSH private key container.
fn openssh_cipher(text: &str) -> Option<String> {
    const BEGIN: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";
    const MAGIC: &[u8] = b"openssh-key-v1\0";
    let start = text.find(BEGIN)? + BEGIN.len();
    let body: String = text[start..]
        .lines()
        .take_while(|l| !l.starts_with("-----END"))
        .flat_map(|l| l.trim().chars())
        .collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body)
        .ok()?;
    let rest = bytes.strip_prefix(MAGIC)?;
    let len = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
    let name = rest.get(4..4 + len)?;
    Some(String::from_utf8_lossy(name).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::ssh_key::{private::Ed25519Keypair, LineEnding, PrivateKey};

    /// Keys are made here from a fixed seed, so no key material lives in the
    /// repository.
    fn key() -> PrivateKey {
        PrivateKey::from(Ed25519Keypair::from_seed(&[7u8; 32]))
    }

    fn encrypted_text(passphrase: &str) -> String {
        let mut rng = Seeded(1);
        key()
            .encrypt(&mut rng, passphrase)
            .unwrap()
            .to_openssh(LineEnding::LF)
            .unwrap()
            .to_string()
    }

    #[test]
    fn a_plain_key_is_ok_whatever_passphrase_comes_with_it() {
        let text = key().to_openssh(LineEnding::CRLF).unwrap().to_string();
        let want = KeyCheck::Ok {
            algorithm: "ssh-ed25519".into(),
            encrypted: false,
        };
        assert_eq!(check(&text, None), want);
        assert_eq!(check(&format!("\n{text}\n\n"), Some("ignored")), want);
    }

    #[test]
    fn an_encrypted_key_asks_for_its_passphrase_and_tells_a_wrong_one() {
        let text = encrypted_text("right horse");
        assert_eq!(openssh_cipher(&text).as_deref(), Some("aes256-ctr"));
        assert_eq!(check(&text, None), KeyCheck::NeedsPassphrase);
        assert_eq!(check(&text, Some("")), KeyCheck::NeedsPassphrase);
        assert_eq!(check(&text, Some("wrong")), KeyCheck::WrongPassphrase);
        assert_eq!(
            check(&text, Some("right horse")),
            KeyCheck::Ok {
                algorithm: "ssh-ed25519".into(),
                encrypted: true
            }
        );
    }

    #[test]
    fn the_public_half_is_named_as_such() {
        let public = key().public_key().to_openssh().unwrap();
        assert_eq!(check(&public, None), KeyCheck::PublicKey);
        assert_eq!(
            check(
                "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----",
                None
            ),
            KeyCheck::PublicKey
        );
    }

    #[test]
    fn other_files_are_not_keys_and_big_ones_are_refused_unread() {
        assert_eq!(
            check("hello, this is a shopping list", None),
            KeyCheck::NotAKey
        );
        assert_eq!(check("", None), KeyCheck::NotAKey);
        assert_eq!(check(&"A".repeat(MAX_KEY + 1), None), KeyCheck::TooLarge);
    }

    #[test]
    fn the_answer_is_shaped_for_the_ui() {
        let v = serde_json::to_value(KeyCheck::Ok {
            algorithm: "ssh-ed25519".into(),
            encrypted: true,
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({"status": "ok", "algorithm": "ssh-ed25519", "encrypted": true})
        );
        assert_eq!(
            serde_json::to_value(KeyCheck::WrongPassphrase).unwrap(),
            serde_json::json!({"status": "wrong-passphrase"})
        );
    }

    /// A predictable generator, enough for a salt and an IV in a test.
    struct Seeded(u64);

    impl Seeded {
        fn step(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0
        }
    }

    impl russh::keys::ssh_key::rand_core::TryRng for Seeded {
        type Error = std::convert::Infallible;
        fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
            Ok(self.step() as u32)
        }
        fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
            Ok(self.step())
        }
        fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), Self::Error> {
            for b in dest {
                *b = (self.step() >> 56) as u8;
            }
            Ok(())
        }
    }

    impl russh::keys::ssh_key::rand_core::TryCryptoRng for Seeded {}
}
