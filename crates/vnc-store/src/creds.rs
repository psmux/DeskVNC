//! Credential storage: OS keychain first, encrypted file as fallback.
//!
//! All calls are blocking (the OS keychain APIs and Argon2 are synchronous).
//! Callers on an async runtime must wrap them in
//! `tokio::task::spawn_blocking`, never call these on the render path.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use parking_lot::Mutex;
use zeroize::{Zeroize, Zeroizing};

use crate::{Error, Result, StoredCredentials};

/// Keychain service name. The account is always the host profile UUID, /// never `user@host`, so renaming a host never orphans a credential and no
/// host data leaks into the keychain index.
pub const KEYRING_SERVICE: &str = "com.deskvncviewer.app";

/// Windows Credential Manager hard cap (`CRED_MAX_CREDENTIAL_BLOB_SIZE`).
/// Enforced on every platform so profiles stay portable.
pub const MAX_CREDENTIAL_BLOB: usize = 2560;

const PROBE_ACCOUNT: &str = "__deskvnc_probe__";

const CRED_FILE: &str = "credentials.enc";
const MAGIC: &[u8; 4] = b"DVCV";
const FORMAT_VERSION: u8 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
/// magic(4) + version(1) + m_cost(4) + t_cost(4) + p(4) + salt(16) + nonce(24)
const HEADER_LEN: usize = 4 + 1 + 4 + 4 + 4 + SALT_LEN + NONCE_LEN;

const DEFAULT_M_COST: u32 = 65536; // KiB => 64 MiB
const DEFAULT_T_COST: u32 = 3;
const DEFAULT_P_COST: u32 = 4;
/// Upper limits for the Argon2 parameters read from a file header. The
/// header is only authenticated after the key is derived, so without these a
/// tampered file could ask for gigabytes of memory or hours of work and hang
/// unlock. They sit far above anything this code writes.
const MAX_M_COST: u32 = 1024 * 1024; // KiB => 1 GiB
const MAX_T_COST: u32 = 64;
const MAX_P_COST: u32 = 64;
const _: () = assert!(
    DEFAULT_M_COST <= MAX_M_COST && DEFAULT_T_COST <= MAX_T_COST && DEFAULT_P_COST <= MAX_P_COST
);

/// Which backend currently serves credentials (for the UI status chip).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum CredentialBackend {
    /// The OS keychain is available and in use.
    OsKeychain,
    /// The encrypted-file fallback is in use and unlocked.
    EncryptedFile,
    /// The encrypted-file fallback is required but not yet unlocked with the
    /// master password.
    Locked,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Backend {
    Unknown,
    Keychain,
    File,
}

/// Derived key + decrypted entries of the encrypted-file fallback.
struct Vault {
    key: Zeroizing<[u8; 32]>,
    salt: [u8; SALT_LEN],
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
    entries: HashMap<String, StoredCredentials>,
}

struct Inner {
    backend: Backend,
    /// `Some` while the file fallback is unlocked.
    vault: Option<Vault>,
    /// Saves refused because the file fallback was locked, by host id, kept
    /// until the person unlocks it so the password they asked us to remember
    /// is written then instead of being lost. Wiped by [`CredentialStore::lock`].
    parked: HashMap<String, StoredCredentials>,
    /// Session cache for keychain-backed credentials, so repeated loads do
    /// not hit the keychain.
    cache: HashMap<String, StoredCredentials>,
    /// KDF parameters used when *creating* a new credential file (existing
    /// files carry their parameters in the header).
    kdf: (u32, u32, u32),
}

/// Secret storage for host credentials.
///
/// Primary backend is the OS keychain (`keyring`); if the platform store is
/// unavailable (headless Linux, locked keyring, unsigned dev build on macOS,
/// ...) it falls back to `data_dir/credentials.enc`, encrypted with
/// XChaCha20-Poly1305 under an Argon2id-derived key.
pub struct CredentialStore {
    data_dir: PathBuf,
    inner: Mutex<Inner>,
    /// Called (without the lock held) every time a save is parked because
    /// the file fallback is locked, so the app can ask for the master password.
    on_locked_save: Mutex<Option<LockedSaveListener>>,
}

/// See [`CredentialStore::set_locked_save_listener`].
pub type LockedSaveListener = Box<dyn Fn(&str) + Send + Sync>;

impl CredentialStore {
    /// Uses the OS keychain; falls back to an encrypted file if unavailable.
    /// Backend detection is lazy (first call that needs it).
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            inner: Mutex::new(Inner {
                backend: Backend::Unknown,
                vault: None,
                parked: HashMap::new(),
                cache: HashMap::new(),
                kdf: (DEFAULT_M_COST, DEFAULT_T_COST, DEFAULT_P_COST),
            }),
            on_locked_save: Mutex::new(None),
        }
    }

    /// Registers the function told about every save that had to wait for the
    /// master password, with the host id it was for.
    pub fn set_locked_save_listener(&self, listener: LockedSaveListener) {
        *self.on_locked_save.lock() = Some(listener);
    }

    /// `true` when the encrypted credential file has been created, so an
    /// unlock checks the master password rather than choosing one.
    pub fn vault_exists(&self) -> bool {
        self.data_dir.join(CRED_FILE).exists()
    }

    /// How many saves are waiting for the store to be unlocked.
    pub fn parked_saves(&self) -> usize {
        self.inner.lock().parked.len()
    }

    /// Forces the encrypted-file backend, bypassing the OS keychain. Used
    /// when the user explicitly opts out of the keychain, and by tests.
    pub fn new_with_file_backend(data_dir: PathBuf) -> Self {
        let store = Self::new(data_dir);
        store.inner.lock().backend = Backend::File;
        store
    }

    #[cfg(test)]
    pub(crate) fn set_kdf_params_for_tests(&self, m_cost: u32, t_cost: u32, p_cost: u32) {
        self.inner.lock().kdf = (m_cost, t_cost, p_cost);
    }

    /// The backend currently in effect (probing the keychain on first call).
    pub fn backend(&self) -> CredentialBackend {
        let mut inner = self.inner.lock();
        self.resolve_backend(&mut inner);
        match inner.backend {
            Backend::Keychain => CredentialBackend::OsKeychain,
            Backend::File if inner.vault.is_some() => CredentialBackend::EncryptedFile,
            _ => CredentialBackend::Locked,
        }
    }

    /// `true` when the encrypted-file fallback is in use and not yet
    /// unlocked. Always `false` when the OS keychain is available.
    pub fn is_locked(&self) -> bool {
        self.backend() == CredentialBackend::Locked
    }

    /// Saves (or replaces) the credentials for a host profile.
    pub fn save(&self, host_id: &str, creds: &StoredCredentials) -> Result<()> {
        // The serialized blob holds every password in cleartext on its way to
        // the keychain, so it is wiped when it goes out of scope. `Zeroizing`
        // wipes the buffer the `String` owns at that moment; `serde_json`
        // grew that buffer while it wrote, and the earlier, smaller
        // allocations holding prefixes of the same JSON were freed unwiped.
        // This narrows the window rather than closing it (PRDRDP/08 §3.6).
        let json = Zeroizing::new(serde_json::to_string(creds)?);
        if json.len() > MAX_CREDENTIAL_BLOB {
            return Err(Error::CredentialTooLarge {
                size: json.len(),
                limit: MAX_CREDENTIAL_BLOB,
            });
        }
        let mut inner = self.inner.lock();
        self.resolve_backend(&mut inner);
        if inner.backend == Backend::Keychain {
            match keychain_set(host_id, &json) {
                Ok(()) => {
                    inner.cache.insert(host_id.to_string(), creds.clone());
                    return Ok(());
                }
                Err(e) if is_unavailable(&e) => {
                    tracing::warn!(error = %e, "keychain became unavailable; falling back to encrypted file");
                    inner.backend = Backend::File;
                }
                Err(e) => return Err(e.into()),
            }
        }
        // Encrypted-file path.
        let Some(vault) = inner.vault.as_mut() else {
            // Locked: keep the credential until the person unlocks the store,
            // merged over anything parked earlier for the same host, and tell
            // the app so it can ask for the master password. The caller still
            // sees `Locked`, because nothing is on disk yet.
            let merged = overlay(inner.parked.remove(host_id), creds);
            inner.parked.insert(host_id.to_string(), merged);
            drop(inner);
            if let Some(listener) = self.on_locked_save.lock().as_ref() {
                listener(host_id);
            }
            return Err(Error::Locked);
        };
        vault.entries.insert(host_id.to_string(), creds.clone());
        self.write_vault(vault)
    }

    /// Loads the credentials for a host profile (`None` if none stored).
    pub fn load(&self, host_id: &str) -> Result<Option<StoredCredentials>> {
        let mut inner = self.inner.lock();
        self.resolve_backend(&mut inner);
        if inner.backend == Backend::Keychain {
            if let Some(hit) = inner.cache.get(host_id) {
                return Ok(Some(hit.clone()));
            }
            match keychain_get(host_id) {
                Ok(Some(json)) => {
                    let json = Zeroizing::new(json);
                    let creds: StoredCredentials = serde_json::from_str(&json)?;
                    inner.cache.insert(host_id.to_string(), creds.clone());
                    return Ok(Some(creds));
                }
                Ok(None) => return Ok(None),
                Err(e) if is_unavailable(&e) => {
                    tracing::warn!(error = %e, "keychain became unavailable; falling back to encrypted file");
                    inner.backend = Backend::File;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let vault = inner.vault.as_ref().ok_or(Error::Locked)?;
        Ok(vault.entries.get(host_id).cloned())
    }

    /// Deletes the credentials for a host profile. Missing entries are not
    /// an error.
    pub fn delete(&self, host_id: &str) -> Result<()> {
        let mut inner = self.inner.lock();
        self.resolve_backend(&mut inner);
        // Evicting the cache entry frees a decrypted credential, so wipe it
        // on the way out rather than leaving it in freed heap.
        if let Some(mut evicted) = inner.cache.remove(host_id) {
            evicted.zeroize();
        }
        if inner.backend == Backend::Keychain {
            match keychain_delete(host_id) {
                Ok(()) => return Ok(()),
                Err(e) if is_unavailable(&e) => {
                    tracing::warn!(error = %e, "keychain became unavailable; falling back to encrypted file");
                    inner.backend = Backend::File;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let vault = inner.vault.as_mut().ok_or(Error::Locked)?;
        if vault.entries.remove(host_id).is_some() {
            self.write_vault(vault)?;
        }
        Ok(())
    }

    /// Unlocks the encrypted-file fallback with the master password.
    /// No-op when the OS keychain is in use. Creates the credential file on
    /// first unlock; on later unlocks a wrong password fails with
    /// [`Error::InvalidMasterPassword`].
    pub fn unlock(&self, master_password: &str) -> Result<()> {
        self.unlock_writing_parked(master_password).map(|_| ())
    }

    /// [`CredentialStore::unlock`], returning the host ids whose parked saves
    /// were written into the store by this unlock, so the caller can update
    /// whatever it shows for them.
    pub fn unlock_writing_parked(&self, master_password: &str) -> Result<Vec<String>> {
        let mut inner = self.inner.lock();
        self.resolve_backend(&mut inner);
        if inner.backend == Backend::Keychain {
            return Ok(Vec::new());
        }
        let path = self.data_dir.join(CRED_FILE);
        let vault = if path.exists() {
            let bytes = std::fs::read(&path)?;
            open_vault(&bytes, master_password)?
        } else {
            // First unlock: create a fresh vault and persist an (empty)
            // credential file so later unlocks verify the password.
            let mut salt = [0u8; SALT_LEN];
            rand_fill(&mut salt);
            let (m_cost, t_cost, p_cost) = inner.kdf;
            let key = derive_key(master_password, &salt, m_cost, t_cost, p_cost)?;
            Vault {
                key,
                salt,
                m_cost,
                t_cost,
                p_cost,
                entries: HashMap::new(),
            }
        };
        let mut vault = vault;
        // Parked saves go in field by field over what the file already holds,
        // the same merge their callers would have done had the store been open.
        let parked: Vec<(String, StoredCredentials)> = inner.parked.drain().collect();
        let mut written = Vec::with_capacity(parked.len());
        for (host_id, creds) in parked {
            let merged = overlay(vault.entries.remove(&host_id), &creds);
            vault.entries.insert(host_id.clone(), merged);
            written.push(host_id);
        }
        self.write_vault(&vault)?;
        inner.vault = Some(vault);
        written.sort();
        Ok(written)
    }

    /// Re-locks the encrypted-file fallback, dropping the derived key and
    /// decrypted entries from memory. No-op when the keychain is in use.
    pub fn lock(&self) {
        let mut inner = self.inner.lock();
        // `Vault::key` is `Zeroizing`, so dropping wipes the derived key. The
        // entries are not: dropping the map alone would leave every decrypted
        // password in freed heap, which is the one thing "lock" must not do.
        if let Some(vault) = inner.vault.as_mut() {
            for creds in vault.entries.values_mut() {
                creds.zeroize();
            }
        }
        inner.vault = None;
        for creds in inner.parked.values_mut() {
            creds.zeroize();
        }
        inner.parked.clear();
        // The keychain cache is the same kind of plaintext and is wiped for
        // the same reason. It is empty on the file backend, so this costs
        // nothing there.
        for creds in inner.cache.values_mut() {
            creds.zeroize();
        }
        inner.cache.clear();
    }

    fn resolve_backend(&self, inner: &mut Inner) {
        if inner.backend == Backend::Unknown {
            // A credential file that exists holds what was saved when the
            // keychain could not take it, so it stays the store. The probe
            // below only reads, and on a desktop with no default keyring a
            // read succeeds while every write fails, so trusting it here
            // would hide the file and every password in it after a restart.
            inner.backend = choose_backend(
                self.data_dir.join(CRED_FILE).exists(),
                keychain_available,
            );
            if inner.backend == Backend::File {
                tracing::info!("no usable OS keychain; using encrypted-file credential fallback");
            }
        }
    }

    /// Encrypts and atomically writes the vault to `credentials.enc`
    /// (mode 0600 on unix). A fresh random nonce is used for every write and
    /// the whole cleartext header is bound as AAD, so the KDF parameters
    /// cannot be downgraded without breaking authentication.
    fn write_vault(&self, vault: &Vault) -> Result<()> {
        let plaintext = Zeroizing::new(serde_json::to_vec(&vault.entries)?);

        let mut nonce = [0u8; NONCE_LEN];
        rand_fill(&mut nonce);
        let mut header = Vec::with_capacity(HEADER_LEN);
        header.extend_from_slice(MAGIC);
        header.push(FORMAT_VERSION);
        header.extend_from_slice(&vault.m_cost.to_le_bytes());
        header.extend_from_slice(&vault.t_cost.to_le_bytes());
        header.extend_from_slice(&vault.p_cost.to_le_bytes());
        header.extend_from_slice(&vault.salt);
        header.extend_from_slice(&nonce);
        debug_assert_eq!(header.len(), HEADER_LEN);

        let cipher = XChaCha20Poly1305::new((&*vault.key).into());
        let ciphertext = cipher
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plaintext.as_slice(),
                    aad: &header,
                },
            )
            .map_err(|_| Error::Crypto("encryption failed".into()))?;

        std::fs::create_dir_all(&self.data_dir)?;
        let tmp = self.data_dir.join(format!("{CRED_FILE}.tmp"));
        {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts.open(&tmp)?;
            f.write_all(&header)?;
            f.write_all(&ciphertext)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, self.data_dir.join(CRED_FILE))?;
        Ok(())
    }
}

/// `top` written over `base` field by field: a field `top` leaves empty keeps
/// what `base` holds.
fn overlay(base: Option<StoredCredentials>, top: &StoredCredentials) -> StoredCredentials {
    let mut out = base.unwrap_or_default();
    let pick = |dst: &mut Option<String>, src: &Option<String>| {
        if src.is_some() {
            *dst = src.clone();
        }
    };
    pick(&mut out.vnc_password, &top.vnc_password);
    pick(&mut out.vencrypt_user, &top.vencrypt_user);
    pick(&mut out.vencrypt_pass, &top.vencrypt_pass);
    pick(&mut out.ssh_passphrase, &top.ssh_passphrase);
    pick(&mut out.rdp_user, &top.rdp_user);
    pick(&mut out.rdp_domain, &top.rdp_domain);
    pick(&mut out.rdp_password, &top.rdp_password);
    pick(&mut out.ssh_user, &top.ssh_user);
    pick(&mut out.ssh_password, &top.ssh_password);
    pick(&mut out.rdg_password, &top.rdg_password);
    out
}

/// Parses + decrypts a credential file with the given master password.
fn open_vault(bytes: &[u8], master_password: &str) -> Result<Vault> {
    if bytes.len() < HEADER_LEN {
        return Err(Error::MalformedCredentialFile("file too short".into()));
    }
    let (header, ciphertext) = bytes.split_at(HEADER_LEN);
    if &header[0..4] != MAGIC {
        return Err(Error::MalformedCredentialFile("bad magic".into()));
    }
    if header[4] != FORMAT_VERSION {
        return Err(Error::MalformedCredentialFile(format!(
            "unsupported format version {}",
            header[4]
        )));
    }
    let le_u32 = |off: usize| -> u32 {
        let mut b = [0u8; 4];
        b.copy_from_slice(&header[off..off + 4]);
        u32::from_le_bytes(b)
    };
    let m_cost = le_u32(5);
    let t_cost = le_u32(9);
    let p_cost = le_u32(13);
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&header[17..17 + SALT_LEN]);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&header[17 + SALT_LEN..HEADER_LEN]);
    if m_cost > MAX_M_COST || t_cost > MAX_T_COST || p_cost > MAX_P_COST {
        return Err(Error::MalformedCredentialFile(format!(
            "Argon2 parameters out of range (m={m_cost} KiB, t={t_cost}, p={p_cost})"
        )));
    }

    let key = derive_key(master_password, &salt, m_cost, t_cost, p_cost)?;
    let cipher = XChaCha20Poly1305::new((&*key).into());
    let plaintext = cipher
        .decrypt(
            &XNonce::from(nonce),
            Payload {
                msg: ciphertext,
                aad: header,
            },
        )
        .map_err(|_| Error::InvalidMasterPassword)?;
    let plaintext = Zeroizing::new(plaintext);
    let entries: HashMap<String, StoredCredentials> = serde_json::from_slice(&plaintext)?;
    Ok(Vault {
        key,
        salt,
        m_cost,
        t_cost,
        p_cost,
        entries,
    })
}

/// Argon2id KDF. The password bytes are copied into a zeroized buffer; the
/// returned key is zeroized on drop.
fn derive_key(
    password: &str,
    salt: &[u8; SALT_LEN],
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
) -> Result<Zeroizing<[u8; 32]>> {
    let params = argon2::Params::new(m_cost, t_cost, p_cost, Some(32))
        .map_err(|e| Error::Crypto(format!("bad Argon2 params: {e}")))?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let pw = Zeroizing::new(password.as_bytes().to_vec());
    let mut key = Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(&pw, salt, key.as_mut())
        .map_err(|e| Error::Crypto(format!("Argon2 failure: {e}")))?;
    Ok(key)
}

/// Fill `buf` with operating-system entropy.
///
/// This produces the vault salt and the XChaCha20-Poly1305 nonce. A predictable
/// value here is catastrophic: reusing a nonce under the same key destroys
/// confidentiality outright, and a predictable salt makes the Argon2 work
/// precomputable.
///
/// rand 0.10 replaced the panic-on-failure `OsRng` with the fallible `SysRng`.
/// There is no safe fallback for "the OS CSPRNG is unreachable", so this keeps
/// the old behaviour and aborts rather than emitting weak key material.
fn rand_fill(buf: &mut [u8]) {
    use rand::rngs::SysRng;
    use rand::TryRng;
    SysRng
        .try_fill_bytes(buf)
        .expect("OS CSPRNG unavailable; refusing to generate credential material");
}

// ---- keychain helpers ------------------------------------------------------

/// Errors that mean "this platform's secure storage is not usable" and should
/// trigger the encrypted-file fallback (vs. per-entry errors like NoEntry).
fn is_unavailable(err: &keyring::Error) -> bool {
    matches!(
        err,
        keyring::Error::PlatformFailure(_) | keyring::Error::NoStorageAccess(_)
    )
}

/// The backend for a store that has not picked one yet. An existing file
/// wins without asking the keychain anything; otherwise `keychain` decides.
fn choose_backend(file_exists: bool, keychain: impl FnOnce() -> bool) -> Backend {
    if file_exists || !keychain() {
        Backend::File
    } else {
        Backend::Keychain
    }
}

/// Cheap availability probe: reading a nonexistent entry. `NoEntry` proves
/// the store answered; platform/access failures mean fallback. Then, where a
/// read can succeed while every write fails, whether a write has somewhere
/// to go, so the first answer (the one Preferences shows) is the real one
/// rather than whatever the first save finds out. Neither step writes, and
/// neither shows a prompt.
fn keychain_available() -> bool {
    let answers = match keyring::Entry::new(KEYRING_SERVICE, PROBE_ACCOUNT) {
        Ok(entry) => match entry.get_password() {
            Ok(_) | Err(keyring::Error::NoEntry) => true,
            Err(e) => !is_unavailable(&e),
        },
        Err(_) => false,
    };
    answers && keychain_writable()
}

/// Linux: keyring writes a new entry into the Secret Service's default
/// collection and never creates one, so on a desktop with no default
/// keyring (none was ever made, or the person cancelled the "choose a
/// password for the new keyring" prompt) a read answers while every write
/// fails. Asking which collection the `default` alias names is a read that
/// shows nothing; the unlock prompt of a locked default keyring still waits
/// for the first write, as it always has.
#[cfg(target_os = "linux")]
fn keychain_writable() -> bool {
    use secret_service::{blocking::SecretService, EncryptionType};
    match SecretService::connect(EncryptionType::Plain) {
        Ok(service) => match service.get_default_collection() {
            Ok(_) => true,
            Err(e) => {
                tracing::info!(error = %e, "the Secret Service has no default keyring");
                false
            }
        },
        Err(e) => {
            tracing::info!(error = %e, "could not reach the Secret Service");
            false
        }
    }
}

/// Elsewhere a keychain that answers a read takes writes too.
#[cfg(not(target_os = "linux"))]
fn keychain_writable() -> bool {
    true
}

fn keychain_set(host_id: &str, json: &str) -> std::result::Result<(), keyring::Error> {
    keyring::Entry::new(KEYRING_SERVICE, host_id)?.set_password(json)
}

fn keychain_get(host_id: &str) -> std::result::Result<Option<String>, keyring::Error> {
    match keyring::Entry::new(KEYRING_SERVICE, host_id)?.get_password() {
        Ok(json) => Ok(Some(json)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e),
    }
}

fn keychain_delete(host_id: &str) -> std::result::Result<(), keyring::Error> {
    match keyring::Entry::new(KEYRING_SERVICE, host_id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An existing file is the store without asking the keychain; without
    /// one the keychain's answer decides, before anything is saved.
    #[test]
    fn the_backend_is_known_before_the_first_save() {
        let asked = std::cell::Cell::new(0);
        let ask = |answer: bool| {
            let asked = &asked;
            move || {
                asked.set(asked.get() + 1);
                answer
            }
        };
        assert!(choose_backend(true, ask(true)) == Backend::File);
        assert_eq!(asked.get(), 0);
        assert!(choose_backend(false, ask(false)) == Backend::File);
        assert!(choose_backend(false, ask(true)) == Backend::Keychain);
        assert_eq!(asked.get(), 2);
    }

    fn file_store(dir: &std::path::Path) -> CredentialStore {
        let store = CredentialStore::new_with_file_backend(dir.to_path_buf());
        // Weak KDF params keep the test fast; the format/logic is identical.
        store.set_kdf_params_for_tests(8, 1, 1);
        store
    }

    fn sample_creds() -> StoredCredentials {
        StoredCredentials {
            vnc_password: Some("vnc-pass-123".into()),
            vencrypt_user: Some("alice".into()),
            vencrypt_pass: Some("tls-pass-456".into()),
            ssh_passphrase: Some("ssh-pass-789".into()),
            rdp_user: Some("rdp-user-sentinel".into()),
            rdp_domain: Some("corp.example".into()),
            rdp_password: Some("rdp-pass-sentinel".into()),
            ssh_user: None,
            ssh_password: None,
            rdg_password: None,
            secret: None,
        }
    }

    #[test]
    fn locked_until_unlocked() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        assert!(store.is_locked());
        assert_eq!(store.backend(), CredentialBackend::Locked);
        assert!(matches!(store.load("x"), Err(Error::Locked)));
        assert!(matches!(
            store.save("x", &sample_creds()),
            Err(Error::Locked)
        ));
        assert!(matches!(store.delete("x"), Err(Error::Locked)));
    }

    /// After a restart the store must open the file it wrote, not trust a
    /// keychain probe that answered reads while refusing writes.
    #[test]
    fn an_existing_credential_file_is_the_store_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = file_store(dir.path());
            store.unlock("pw").unwrap();
            store.save("h", &sample_creds()).unwrap();
        }
        let reopened = CredentialStore::new(dir.path().to_path_buf());
        assert_eq!(reopened.backend(), CredentialBackend::Locked);
        reopened.unlock("pw").unwrap();
        assert_eq!(
            reopened
                .load("h")
                .unwrap()
                .and_then(|c| c.vnc_password)
                .as_deref(),
            Some("vnc-pass-123")
        );
    }

    /// Uses only the API that existed before the fix, so it shows the old
    /// behaviour failing: the password was gone after the unlock.
    #[test]
    fn a_password_saved_while_locked_is_there_after_the_unlock() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        assert!(store.save("host-1", &sample_creds()).is_err());
        store.unlock("chosen after the save").unwrap();
        let got = store.load("host-1").unwrap();
        assert_eq!(
            got.and_then(|c| c.vnc_password).as_deref(),
            Some("vnc-pass-123")
        );
    }

    /// The Linux finding: with no usable keyring the store is the encrypted
    /// file and locked, and a password the person asked us to remember was
    /// dropped. It now waits for the unlock and is written by it.
    #[test]
    fn a_save_refused_while_locked_is_written_when_the_store_is_unlocked() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        let told = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = told.clone();
        store.set_locked_save_listener(Box::new(move |host| seen.lock().push(host.to_string())));

        assert!(matches!(
            store.save("host-1", &sample_creds()),
            Err(Error::Locked)
        ));
        assert_eq!(*told.lock(), vec!["host-1".to_string()]);
        assert_eq!(store.parked_saves(), 1);
        assert!(!store.vault_exists());

        let written = store
            .unlock_writing_parked("first master password")
            .unwrap();
        assert_eq!(written, vec!["host-1".to_string()]);
        assert!(store.vault_exists());
        assert_eq!(store.parked_saves(), 0);

        // Survives a lock cycle, so it is on disk and not only in memory.
        store.lock();
        store.unlock("first master password").unwrap();
        let got = store
            .load("host-1")
            .unwrap()
            .expect("parked save was written");
        assert_eq!(got.vnc_password.as_deref(), Some("vnc-pass-123"));
    }

    #[test]
    fn a_parked_save_merges_over_what_the_file_already_holds() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("pw").unwrap();
        let first = StoredCredentials {
            ssh_passphrase: Some("kept".into()),
            ..Default::default()
        };
        store.save("h", &first).unwrap();
        store.lock();
        let later = StoredCredentials {
            vnc_password: Some("new".into()),
            ..Default::default()
        };
        assert!(matches!(store.save("h", &later), Err(Error::Locked)));
        store.unlock("pw").unwrap();
        let got = store.load("h").unwrap().unwrap();
        assert_eq!(got.ssh_passphrase.as_deref(), Some("kept"));
        assert_eq!(got.vnc_password.as_deref(), Some("new"));
    }

    #[test]
    fn a_wrong_master_password_keeps_the_parked_save_and_lock_wipes_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("right").unwrap();
        store.lock();
        assert!(matches!(
            store.save("h", &sample_creds()),
            Err(Error::Locked)
        ));
        assert!(store.unlock("wrong").is_err());
        assert_eq!(store.parked_saves(), 1);
        store.lock();
        assert_eq!(store.parked_saves(), 0);
        store.unlock("right").unwrap();
        assert!(store.load("h").unwrap().is_none());
    }

    #[test]
    fn encrypted_file_save_lock_unlock_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("correct horse battery staple").unwrap();
        assert!(!store.is_locked());
        assert_eq!(store.backend(), CredentialBackend::EncryptedFile);

        store.save("host-1", &sample_creds()).unwrap();
        assert!(dir.path().join("credentials.enc").exists());

        store.lock();
        assert!(store.is_locked());
        assert!(matches!(store.load("host-1"), Err(Error::Locked)));

        store.unlock("correct horse battery staple").unwrap();
        let got = store
            .load("host-1")
            .unwrap()
            .expect("credentials survive lock cycle");
        assert_eq!(got.vnc_password.as_deref(), Some("vnc-pass-123"));
        assert_eq!(got.vencrypt_user.as_deref(), Some("alice"));
        assert_eq!(got.vencrypt_pass.as_deref(), Some("tls-pass-456"));
        assert_eq!(got.ssh_passphrase.as_deref(), Some("ssh-pass-789"));
        assert_eq!(got.rdp_user.as_deref(), Some("rdp-user-sentinel"));
        assert_eq!(got.rdp_domain.as_deref(), Some("corp.example"));
        assert_eq!(got.rdp_password.as_deref(), Some("rdp-pass-sentinel"));
        assert!(store.load("unknown-host").unwrap().is_none());

        // A fresh store instance (new process) can also unlock and read.
        let store2 = file_store(dir.path());
        store2.unlock("correct horse battery staple").unwrap();
        assert!(store2.load("host-1").unwrap().is_some());

        // Delete removes and persists.
        store2.delete("host-1").unwrap();
        assert!(store2.load("host-1").unwrap().is_none());
        let store3 = file_store(dir.path());
        store3.unlock("correct horse battery staple").unwrap();
        assert!(store3.load("host-1").unwrap().is_none());
    }

    /// The VNC account name the host editor saves for Apple Screen Sharing
    /// (issue #9) survives a save and a fresh load, in camelCase JSON as
    /// the webview sends it, and a name with no password is not mistaken for
    /// a credential the connect path could use on its own.
    #[test]
    fn a_vnc_user_name_round_trips_through_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("pw").unwrap();

        let sent: StoredCredentials = serde_json::from_str(r#"{"vencryptUser":"alex"}"#).unwrap();
        store.save("mac", &sent).unwrap();
        let named = store.load("mac").unwrap().expect("saved");
        assert_eq!(named.vencrypt_user.as_deref(), Some("alex"));
        assert!(!named.has_for(crate::ProtocolKind::Vnc));

        let paired = StoredCredentials {
            vencrypt_pass: Some("secret".into()),
            ..named
        };
        store.save("mac", &paired).unwrap();

        let reopened = file_store(dir.path());
        reopened.unlock("pw").unwrap();
        let got = reopened.load("mac").unwrap().expect("saved");
        assert_eq!(got.vencrypt_user.as_deref(), Some("alex"));
        assert_eq!(got.vencrypt_pass.as_deref(), Some("secret"));
        assert!(got.has_for(crate::ProtocolKind::Vnc));
    }

    /// Locking must wipe the decrypted entries, not merely drop the map.
    ///
    /// Safe Rust cannot read freed memory, so "the heap is clean" is not a
    /// testable claim and this does not pretend to make it. What it asserts is
    /// the structural half: `lock` reached every entry and called `Zeroize` on
    /// it (PRDRDP/08 §3.6). The counter lives on the model and is `cfg(test)`
    /// only, so a release build pays nothing for it.
    #[test]
    fn locking_zeroizes_every_decrypted_entry() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("pw").unwrap();
        store.save("host-1", &sample_creds()).unwrap();
        store.save("host-2", &sample_creds()).unwrap();

        let before = crate::models::zeroize_calls();
        store.lock();
        let wiped = crate::models::zeroize_calls() - before;
        assert_eq!(wiped, 2, "one wipe per decrypted entry, not one per vault");

        // And the credentials are still on disk, so the wipe is of memory
        // rather than of the file.
        store.unlock("pw").unwrap();
        assert!(store.load("host-1").unwrap().is_some());
    }

    /// Deleting a credential evicts a decrypted copy from the cache, so that
    /// copy is wiped rather than dropped.
    #[test]
    fn deleting_wipes_the_cached_copy() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("pw").unwrap();
        store.save("host-1", &sample_creds()).unwrap();
        // The file backend keeps no cache, so seed one the way the keychain
        // path does, to prove `delete` reaches it.
        store
            .inner
            .lock()
            .cache
            .insert("host-1".to_string(), sample_creds());

        let before = crate::models::zeroize_calls();
        store.delete("host-1").unwrap();
        assert_eq!(crate::models::zeroize_calls() - before, 1);
        assert!(store.load("host-1").unwrap().is_none());
    }

    /// A credential file written by an earlier build still opens. The bytes
    /// were produced outside this crate with argon2 0.5.3 and
    /// chacha20poly1305 0.10.1, the versions DeskVNC shipped before the
    /// move to argon2 0.6 and chacha20poly1305 0.11: Argon2id with m=8, t=1,
    /// p=1, salt 0x11 x16, nonce 0x22 x24, and the header as AAD, exactly as
    /// `write_vault` lays it out. A KDF or AEAD upgrade that changed a single
    /// output byte would lock every existing user out of their vault, and the
    /// round trip tests above cannot see that because they write and read
    /// with the same build.
    #[test]
    fn a_vault_written_by_the_previous_crypto_crates_still_opens() {
        const KEY: &str = "60ff1f9d21b21b002c061b8f0429acd03583bd3da3d4f1261e5dcd03bafb5aef";
        const FILE: &str = "445643560108000000010000000100000011111111111111111111111111111111\
            2222222222222222222222222222222222222222222222221d6d7f919f205f912cce0a0104f66af0af53\
            3e73035f53a0c388d7f22f19240fc3ba18a8ca2a6798cae06e26eca78b42db51dd2b2203da22f563cfbe\
            c07f25432acb95b87e57b64b983aacb4e51f70796460424d0f8243";
        let password = "correct horse battery staple";

        let key = derive_key(password, &[0x11; SALT_LEN], 8, 1, 1).unwrap();
        assert_eq!(hex::encode(*key), KEY);

        let vault = open_vault(&hex::decode(FILE).unwrap(), password).unwrap();
        assert_eq!(hex::encode(*vault.key), KEY);
        let entry = &vault.entries["host-1"];
        assert_eq!(entry.vnc_password.as_deref(), Some("vnc-pass-123"));
        assert_eq!(entry.rdp_user.as_deref(), Some("rdp-user-sentinel"));
        assert!(matches!(
            open_vault(&hex::decode(FILE).unwrap(), "wrong"),
            Err(Error::InvalidMasterPassword)
        ));
    }

    #[test]
    fn wrong_master_password_fails() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("right-password").unwrap();
        store.save("host-1", &sample_creds()).unwrap();
        store.lock();

        assert!(matches!(
            store.unlock("wrong-password"),
            Err(Error::InvalidMasterPassword)
        ));
        assert!(store.is_locked());

        let fresh = file_store(dir.path());
        assert!(matches!(
            fresh.unlock("also-wrong"),
            Err(Error::InvalidMasterPassword)
        ));
    }

    #[test]
    fn tampered_header_fails_authentication() {
        // Flipping a KDF-parameter byte in the cleartext header must break
        // the AAD check (downgrade protection), not silently rescale.
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("pw").unwrap();
        store.save("host-1", &sample_creds()).unwrap();
        store.lock();

        let path = dir.path().join("credentials.enc");
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[5] ^= 0xff; // low byte of m_cost
                          // Re-derive would use the tampered params, so decryption must fail
                          // regardless of which password is supplied.
        assert!(open_vault(&bytes, "pw").is_err());
    }

    #[test]
    fn a_huge_kdf_cost_in_the_header_is_refused_before_deriving() {
        // A tampered header asking for 4 TiB of memory must fail at once as a
        // malformed file, not hang unlock trying to allocate it.
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("pw").unwrap();
        store.save("host-1", &sample_creds()).unwrap();
        store.lock();

        let path = dir.path().join("credentials.enc");
        let mut bytes = std::fs::read(&path).unwrap();
        for (off, value) in [(5, u32::MAX), (9, 1), (13, 1)] {
            bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
        }
        let started = std::time::Instant::now();
        assert!(matches!(
            open_vault(&bytes, "pw"),
            Err(Error::MalformedCredentialFile(_))
        ));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));

        bytes[5..9].copy_from_slice(&8u32.to_le_bytes());
        bytes[9..13].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            open_vault(&bytes, "pw"),
            Err(Error::MalformedCredentialFile(_))
        ));
    }

    #[test]
    fn oversize_blob_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("pw").unwrap();
        let big = StoredCredentials {
            vnc_password: Some("x".repeat(MAX_CREDENTIAL_BLOB + 1)),
            ..Default::default()
        };
        match store.save("host-1", &big) {
            Err(Error::CredentialTooLarge { size, limit }) => {
                assert!(size > limit);
                assert_eq!(limit, MAX_CREDENTIAL_BLOB);
            }
            other => panic!("expected CredentialTooLarge, got {other:?}"),
        }
    }

    #[test]
    fn credential_file_has_no_plaintext_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_store(dir.path());
        store.unlock("pw").unwrap();
        store.save("host-1", &sample_creds()).unwrap();

        let path = dir.path().join("credentials.enc");
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"DVCV");
        for secret in [
            "vnc-pass-123",
            "tls-pass-456",
            "ssh-pass-789",
            "alice",
            "host-1",
            "rdp-user-sentinel",
            "corp.example",
            "rdp-pass-sentinel",
        ] {
            let needle = secret.as_bytes();
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle),
                "plaintext {secret:?} leaked into credentials.enc"
            );
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "credential file must be 0600");
        }
    }

    /// Exercises the real OS keychain. Ignored by default: CI environments
    /// often have no usable keychain, and this writes to the developer's
    /// real credential store. Run with `cargo test -- --ignored`.
    #[test]
    #[ignore = "touches the real OS keychain"]
    fn os_keychain_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = CredentialStore::new(dir.path().to_path_buf());
        if store.backend() != CredentialBackend::OsKeychain {
            eprintln!("skipping: no usable OS keychain on this machine");
            return;
        }
        let host_id = format!("test-{}", uuid::Uuid::new_v4());
        store.save(&host_id, &sample_creds()).unwrap();
        let got = store.load(&host_id).unwrap().unwrap();
        assert_eq!(got.vnc_password.as_deref(), Some("vnc-pass-123"));
        store.delete(&host_id).unwrap();
        // Cache was cleared too, so this is a real keychain miss.
        assert!(store.load(&host_id).unwrap().is_none());
    }
}
