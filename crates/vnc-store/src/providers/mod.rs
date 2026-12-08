//! Password managers a saved credential can keep its login in.
//!
//! The keychain ([`crate::CredentialStore`]) is where DeskVNC keeps a secret
//! somebody typed into it. A provider is the other direction: the secret
//! already lives in a password manager, and a saved credential only says which
//! item it is ([`VaultRef`]). Nothing from the vault is written to the
//! profile database or to the keychain; the login is fetched when a session
//! connects and dropped when the handshake has it.
//!
//! One trait, [`SecretProvider`], a static [`catalog`] of every
//! implementation this build ships, and a [`ProviderRegistry`] that holds
//! only the ones this person has added:
//!
//! - [`Bitwarden`], through the official `bw` command line client.
//!
//! Nothing here runs for somebody who has added none. The registry starts
//! empty, reads which providers were added from a record in the
//! [`crate::CredentialStore`] (never the profile database, which the webview
//! can write), and refuses every call for a provider that is not in it
//! before any process starts. See `docs/CREDENTIAL_PROVIDERS.md`.
//!
//! All calls block (a provider usually runs a child process or talks to a
//! local agent). Callers on an async runtime wrap them in
//! `tokio::task::spawn_blocking`, like every other call into this crate.

mod bitwarden;
mod registry;

use std::collections::HashMap;

use remote_core::ProtocolKind;
use zeroize::{Zeroize, Zeroizing};

use crate::{normalize_address, CredentialKind, HostProfile, Result, Store, StoredCredentials};

pub use bitwarden::{Bitwarden, BwOutput, BwRunner};
pub use registry::{
    catalog, catalog_entry, ApprovedBinding, CatalogEntry, CatalogInfo, Clock, Dialed,
    EnabledProvider, ProviderConfig, ProviderFactory, ProviderRegistry, Resolution, SystemClock,
    Via, Who, CLOCK_JUMP_SLACK, DEFAULT_IDLE_LOCK_MINUTES, MAX_IDLE_LOCK_MINUTES, PROVIDERS_RECORD,
    TICK_INTERVAL,
};

/// What a provider can do right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderState {
    /// Unlocked: items can be searched and fetched.
    Ready,
    /// Signed in, and waiting for the master password.
    Locked,
    /// Installed, but nobody has signed in to it on this computer.
    SignedOut,
    /// The program this provider talks to is not on this computer.
    NotInstalled,
    /// The provider answered with something this build could not read.
    Error,
}

/// A provider's state, with the two things worth showing beside it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    pub state: ProviderState,
    /// The account signed in, when the provider says. Not a secret.
    pub account: Option<String>,
    /// A sentence for the person, when the state alone does not say enough.
    pub detail: Option<String>,
}

impl ProviderStatus {
    pub fn new(state: ProviderState) -> Self {
        Self {
            state,
            account: None,
            detail: None,
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// The most items one search hands to the webview, cut after ranking so a
/// login for the host being edited is never lost behind 50 others.
pub const MAX_RESULTS: usize = 50;

/// The most machines one item lists. An item with more login URIs than this
/// is not one machine's login anyway.
pub(crate) const MAX_TARGETS: usize = 10;

/// Longest login URI read as a machine. Anything longer is not an address.
const MAX_URI_BYTES: usize = 512;

/// One machine a login item's URI names. Not a secret: an address, and the
/// port and scheme when the URI has them.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultTarget {
    /// Lower case, `"rdp"` or `"https"`; `None` when the URI had no `://`.
    pub scheme: Option<String>,
    /// The host as written (case kept), with no brackets and no user info.
    pub address: String,
    pub port: Option<u16>,
}

impl VaultTarget {
    /// Reads one login URI as the machine it names, or `None` when it names
    /// none: blank, with spaces in it, an app id (`androidapp://`,
    /// `iosapp://`), no host, or a port that is not a port.
    pub fn parse(uri: &str) -> Option<VaultTarget> {
        let uri = uri.trim();
        if uri.is_empty() || uri.len() > MAX_URI_BYTES || uri.contains(char::is_whitespace) {
            return None;
        }
        let (scheme, rest) = match uri.split_once("://") {
            Some((scheme, rest)) => {
                let scheme = scheme.to_ascii_lowercase();
                if scheme == "androidapp" || scheme == "iosapp" {
                    return None;
                }
                (Some(scheme).filter(|s| !s.is_empty()), rest)
            }
            None => (None, uri),
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let hostport = match authority.rfind('@') {
            Some(at) => &authority[at + 1..],
            None => authority,
        };
        let (address, port) = if let Some(inner) = hostport.strip_prefix('[') {
            let (address, after) = inner.split_once(']')?;
            let port = match after {
                "" => None,
                p => Some(p.strip_prefix(':')?),
            };
            (address, port)
        } else if hostport.matches(':').count() == 1 {
            let (address, port) = hostport.split_once(':')?;
            (address, Some(port))
        } else {
            // No colon, or a bare IPv6 address that cannot carry a port.
            (hostport, None)
        };
        let port = match port {
            Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => {
                Some(p.parse::<u16>().ok().filter(|p| *p != 0)?)
            }
            Some(_) => return None,
            None => None,
        };
        if address.is_empty() {
            return None;
        }
        Some(VaultTarget {
            scheme,
            address: address.to_string(),
            port,
        })
    }
}

/// One login in a vault, as the picker shows it. Never carries the password,
/// so it is safe to hand to the webview.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultItem {
    pub id: String,
    pub name: String,
    pub username: Option<String>,
    /// Machines the item's login URIs name, in item order, deduplicated, at
    /// most 10.
    pub targets: Vec<VaultTarget>,
    /// Set by ranking: a target names the `near` host.
    pub matches_host: bool,
}

/// The host a search is for: the one being edited, so its logins come first.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultNear {
    pub address: String,
    #[serde(default)]
    pub port: Option<u16>,
}

/// How well `t` names the `near` host: 0 the same host and port (or the
/// host's port is unknown), 1 the same host with no port in the URI, 2 the
/// same host on another port. `None` for another host. The scheme is not
/// looked at: an `https://` link to a machine still names that machine.
fn host_rank(t: &VaultTarget, near: &VaultNear) -> Option<u8> {
    if !same_host(&t.address, &near.address) {
        return None;
    }
    Some(match (t.port, near.port) {
        (Some(a), Some(b)) if a == b => 0,
        (Some(_), None) => 0,
        (None, _) => 1,
        _ => 2,
    })
}

/// Search results with the `near` host's logins first: same host and port,
/// then same host with no port, then same host on another port, then the
/// rest, each group in the order the provider gave. `matches_host` is set on
/// the first three. With `only_matches` the rest are dropped. Cut to
/// [`MAX_RESULTS`] last. With no `near` host the list is only cut.
pub fn rank_near(
    items: Vec<VaultItem>,
    near: Option<&VaultNear>,
    only_matches: bool,
) -> Vec<VaultItem> {
    let Some(near) = near else {
        let mut items = items;
        items.truncate(MAX_RESULTS);
        return items;
    };
    let mut ranked: Vec<(Option<u8>, VaultItem)> = items
        .into_iter()
        .map(|mut item| {
            let rank = item.targets.iter().filter_map(|t| host_rank(t, near)).min();
            item.matches_host = rank.is_some();
            (rank, item)
        })
        .filter(|(rank, _)| !only_matches || rank.is_some())
        .collect();
    // Stable, so each group keeps the provider's order.
    ranked.sort_by_key(|(rank, _)| rank.unwrap_or(u8::MAX));
    ranked
        .into_iter()
        .map(|(_, item)| item)
        .take(MAX_RESULTS)
        .collect()
}

/// A login fetched from a vault. Deliberately not `Serialize`: it stays in
/// Rust, exactly like [`StoredCredentials`] loaded from the keychain.
///
/// Besides the sign in it carries what the item says about itself, the name
/// and the machines its login URIs name, because the registry decides from
/// those whether this item may sign in to the host being dialed
/// ([`ProviderRegistry::resolve_for_host`]).
#[derive(Default)]
pub struct VaultLogin {
    /// The item's name as the vault has it now. Not a secret.
    pub name: String,
    pub username: Option<String>,
    pub password: Option<String>,
    /// Machines the item's login URIs name, in item order, deduplicated, at
    /// most 10. Not secret.
    pub targets: Vec<VaultTarget>,
}

impl std::fmt::Debug for VaultLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redact = |v: &Option<String>| if v.is_some() { "Some(***)" } else { "None" };
        f.debug_struct("VaultLogin")
            .field("name", &self.name)
            .field("username", &redact(&self.username))
            .field("password", &redact(&self.password))
            .field("targets", &self.targets)
            .finish()
    }
}

impl Drop for VaultLogin {
    fn drop(&mut self) {
        for field in [&mut self.username, &mut self.password] {
            if let Some(value) = field.as_mut() {
                value.zeroize();
            }
        }
    }
}

impl VaultLogin {
    /// The login as the fields `protocol` signs in with.
    ///
    /// A vault item is one user name and one password; the store has a slot
    /// per protocol. VNC fills both of its password slots, because which one
    /// is read depends on the security type the server negotiates.
    ///
    /// An RDP name goes into the user slot whole, `DOMAIN\user` and
    /// `user@domain` alike, and the domain slot is left empty. The RDP core
    /// splits it where it decides who is signing in
    /// (`rdp_core::connection::nla::logon_identity`), and there a name that
    /// carries its own domain keeps it. Split here instead, the domain
    /// became a stored one, which the profile's configured domain overrides:
    /// a host whose settings name `OLDCORP` (an imported `.rdp` file writes
    /// that, and the editor shows no box for it) signed a vault item for
    /// `NEWCORP\alice` in as `OLDCORP\alice`, somebody else's account.
    pub fn into_stored(mut self, protocol: ProtocolKind) -> StoredCredentials {
        let user = self.username.take().filter(|u| !u.trim().is_empty());
        let password = self.password.take().filter(|p| !p.is_empty());
        let mut out = StoredCredentials::default();
        match protocol {
            ProtocolKind::Rdp => {
                out.rdp_user = user;
                out.rdp_password = password;
            }
            ProtocolKind::Ssh => {
                out.ssh_user = user;
                out.ssh_password = password;
            }
            _ => {
                out.vencrypt_user = user;
                out.vencrypt_pass = password.clone();
                out.vnc_password = password;
            }
        }
        out
    }
}

/// What one box of an unlock dialog asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnlockFieldKind {
    /// A password: a masked box, never echoed, never remembered.
    Secret,
    /// Plain text, such as an account name.
    Text,
    /// A path to a file on this computer, such as a key file.
    FilePath,
}

/// One box of an unlock dialog.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnlockField {
    /// The key its value is sent back under, in [`UnlockInput`].
    pub id: String,
    /// What the box is labelled with.
    pub label: String,
    pub kind: UnlockFieldKind,
}

/// How a provider is unlocked.
///
/// Serialized for the webview as `{"kind":"delegated"}` or
/// `{"kind":"fields","fields":[...]}`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", content = "fields", rename_all = "kebab-case")]
pub enum UnlockPrompt {
    /// The provider asks the person itself (its own app or the system's
    /// prompt); DeskVNC shows no boxes and calls
    /// [`SecretProvider::unlock`] with an empty [`UnlockInput`].
    Delegated,
    /// DeskVNC shows these boxes and passes what was typed to
    /// [`SecretProvider::unlock`].
    Fields(Vec<UnlockField>),
}

/// What was typed into an unlock dialog, by [`UnlockField::id`]. Every value
/// is wiped when this is dropped, and `Debug` prints only the ids.
#[derive(Default)]
pub struct UnlockInput {
    fields: HashMap<String, Zeroizing<String>>,
}

impl UnlockInput {
    pub fn new() -> Self {
        Self::default()
    }

    /// The value typed for `id`, when one was.
    pub fn get(&self, id: &str) -> Option<&str> {
        self.fields.get(id).map(|v| v.as_str())
    }

    pub fn insert(&mut self, id: impl Into<String>, value: Zeroizing<String>) {
        self.fields.insert(id.into(), value);
    }

    /// `self` with `value` under `id`.
    pub fn with(mut self, id: impl Into<String>, value: impl Into<String>) -> Self {
        self.insert(id, Zeroizing::new(value.into()));
        self
    }
}

/// The map a Tauri command deserializes, moved in without a copy, so each
/// typed value is wiped when the input is dropped.
impl From<HashMap<String, String>> for UnlockInput {
    fn from(fields: HashMap<String, String>) -> Self {
        Self {
            fields: fields
                .into_iter()
                .map(|(id, value)| (id, Zeroizing::new(value)))
                .collect(),
        }
    }
}

impl std::fmt::Debug for UnlockInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut ids: Vec<&str> = self.fields.keys().map(String::as_str).collect();
        ids.sort_unstable();
        f.debug_struct("UnlockInput").field("ids", &ids).finish()
    }
}

/// A password manager.
///
/// Implementations are `Send + Sync` and keep whatever session they hold
/// behind their own lock; every method may be called from any blocking thread.
///
/// An implementation is built by its [`CatalogEntry::construct`] from the
/// [`ProviderConfig`] the person added, and must not start a process, open a
/// socket or touch a file until one of the methods below is called.
pub trait SecretProvider: Send + Sync {
    /// The stable id stored in a credential's [`VaultRef`]. Lower case,
    /// never shown, never changed once shipped. The same as its
    /// [`CatalogEntry::id`].
    fn id(&self) -> &'static str;

    /// The name people know it by.
    fn name(&self) -> &'static str;

    /// What state it is in. Must never say [`ProviderState::Ready`] for a
    /// session this provider did not open itself through
    /// [`SecretProvider::unlock`] (one exported in the environment, say).
    fn status(&self) -> ProviderStatus;

    /// The boxes the unlock dialog shows, if any.
    fn unlock_prompt(&self) -> UnlockPrompt;

    /// Unlock the vault for this run of the app, with what was typed into
    /// the boxes [`SecretProvider::unlock_prompt`] asked for. A failed
    /// unlock keeps any session that was already open.
    fn unlock(&self, input: &UnlockInput) -> Result<()>;

    /// Forget whatever [`SecretProvider::unlock`] obtained.
    fn lock(&self);

    /// Logins matching `query`, without their passwords.
    fn search(&self, query: &str) -> Result<Vec<VaultItem>>;

    /// The login for one item, by the id [`SecretProvider::search`] returned.
    fn login(&self, item_id: &str) -> Result<VaultLogin>;
}

/// Which vault item a saved credential signs in with: the typed form of the
/// `credentials.vault_*` columns.
///
/// Holds an item's id and, for display only, the name it had when it was
/// picked. No secret, so it is stored in the profile database in clear.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultRef {
    /// A [`SecretProvider::id`].
    pub provider: String,
    pub item_id: String,
    #[serde(default)]
    pub item_name: Option<String>,
}

/// The password manager item `host` signs in with: its saved credential's,
/// when that credential fits the protocol (so never Boundary) and is kept in
/// a vault. A non-password credential with a vault (a hand edit) signs in
/// with what it has and the vault is ignored, with a warning. None for every
/// other host, including one with no credential, a dangling id, or a
/// DeskVNC credential.
///
/// The one rule every connect path asks (the desktop session, the SSH
/// terminal, the Files panel, an agent's sidecar), so a host signs in the
/// same way from each of them. A vault credential is a password credential,
/// so an SSH host that picks one signs in with a password
/// ([`crate::CredentialProfile::apply_ssh_options`]), as it does with a
/// password credential kept in DeskVNC.
pub fn linked_vault_item(store: &Store, host: &HostProfile) -> Result<Option<VaultRef>> {
    let Some(cred) = crate::linked_credential(store, host)? else {
        return Ok(None);
    };
    if cred.vault.is_some() && cred.credential_kind() != Some(CredentialKind::Password) {
        tracing::warn!(host = %host.id, "the saved credential this host names is not a password but names a password manager item; ignoring the item");
        return Ok(None);
    }
    Ok(cred.vault)
}

/// An address as a person or a URI may write it, ready to compare: spaces
/// and IPv6 brackets gone.
pub(crate) fn bare_address(address: &str) -> &str {
    let address = address.trim();
    address
        .strip_prefix('[')
        .and_then(|a| a.strip_suffix(']'))
        .unwrap_or(address)
        .trim()
}

/// The form two addresses are compared in: an IP address in its one
/// canonical spelling (so `FE80:0::1` is `fe80::1`), anything else through
/// [`normalize_address`] (case, a trailing dot).
pub(crate) fn address_key(address: &str) -> String {
    let bare = bare_address(address);
    match bare.parse::<std::net::IpAddr>() {
        Ok(ip) => ip.to_string(),
        Err(_) => normalize_address(bare),
    }
}

/// Whether two addresses name the same machine, by [`address_key`]. No short
/// name folding: `srv01` is not `srv01.corp.example`.
pub(crate) fn same_host(a: &str, b: &str) -> bool {
    let (a, b) = (address_key(a), address_key(b));
    !a.is_empty() && a == b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CredentialProfile;

    fn login(user: Option<&str>, password: Option<&str>) -> VaultLogin {
        VaultLogin {
            username: user.map(str::to_string),
            password: password.map(str::to_string),
            name: String::new(),
            targets: Vec::new(),
        }
    }

    fn temp_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
        (dir, store)
    }

    fn item_ref() -> VaultRef {
        VaultRef {
            provider: "bitwarden".into(),
            item_id: "0e9a1c2e-1111-4222-8333-444455556666".into(),
            item_name: Some("Front desk".into()),
        }
    }

    /// A password credential kept in a vault, saved in `store`.
    fn vault_credential(store: &Store) -> CredentialProfile {
        let cred = CredentialProfile {
            name: "Front desk".into(),
            vault: Some(item_ref()),
            ..Default::default()
        };
        store.save_credential(&cred).unwrap();
        cred
    }

    fn host(protocol: &str, credential_id: Option<&str>) -> HostProfile {
        HostProfile {
            protocol: protocol.into(),
            credential_id: credential_id.map(str::to_string),
            ..HostProfile::default()
        }
    }

    fn vault_item(store: &Store, host: &HostProfile) -> Option<VaultRef> {
        linked_vault_item(store, host).unwrap()
    }

    #[test]
    fn no_credential_means_no_vault_item() {
        let (_dir, store) = temp_store();
        vault_credential(&store);
        for protocol in ["vnc", "rdp", "ssh"] {
            assert_eq!(
                vault_item(&store, &host(protocol, None)),
                None,
                "{protocol}"
            );
            assert_eq!(
                vault_item(&store, &host(protocol, Some(""))),
                None,
                "{protocol}"
            );
        }
    }

    #[test]
    fn a_vault_credential_gives_its_item_for_vnc_rdp_and_ssh() {
        let (_dir, store) = temp_store();
        let cred = vault_credential(&store);
        for protocol in ["vnc", "rdp", "ssh"] {
            assert_eq!(
                vault_item(&store, &host(protocol, Some(&cred.id))),
                Some(item_ref()),
                "{protocol}"
            );
        }
        // An SSH host left on agent auth in its own settings still signs in
        // with a password once it picks a password credential, so the item
        // is the sign in, as a DeskVNC password credential would be.
        let ssh = HostProfile {
            ssh_settings: Some(r#"{"v":1,"auth":"agent"}"#.into()),
            ..host("ssh", Some(&cred.id))
        };
        assert_eq!(vault_item(&store, &ssh), Some(item_ref()));
    }

    #[test]
    fn a_deskvnc_credential_gives_no_vault_item() {
        let (_dir, store) = temp_store();
        let cred = CredentialProfile {
            name: "Office admin".into(),
            username: Some("admin".into()),
            ..Default::default()
        };
        store.save_credential(&cred).unwrap();
        for protocol in ["vnc", "rdp", "ssh"] {
            assert_eq!(
                vault_item(&store, &host(protocol, Some(&cred.id))),
                None,
                "{protocol}"
            );
        }
    }

    /// Writes a credential row by hand, as an older build or a hand edit
    /// could leave it, past the checks [`Store::save_credential`] makes.
    fn hand_written_row(dir: &tempfile::TempDir, id: &str, kind: &str, key_path: Option<&str>) {
        let conn = rusqlite::Connection::open(dir.path().join("deskvnc.db")).unwrap();
        conn.execute(
            "INSERT INTO credentials (id, name, kind, username, key_path, has_secret,
                                      vault_provider, vault_item_id, vault_item_name)
             VALUES (?1, 'Hand edit', ?2, 'ops', ?3, 0, 'bitwarden', 'item-1', 'Item')",
            rusqlite::params![id, kind, key_path],
        )
        .unwrap();
    }

    #[test]
    fn a_dangling_or_misfit_credential_gives_no_vault_item() {
        let (dir, store) = temp_store();
        for protocol in ["vnc", "rdp", "ssh"] {
            assert_eq!(
                vault_item(&store, &host(protocol, Some("no-such-credential"))),
                None,
                "{protocol}"
            );
        }
        // A key credential does not fit a VNC or RDP host, so it is ignored
        // there, item and all.
        hand_written_row(&dir, "key-1", "ssh-key", Some("/keys/k"));
        assert_eq!(vault_item(&store, &host("vnc", Some("key-1"))), None);
        assert_eq!(vault_item(&store, &host("rdp", Some("key-1"))), None);
    }

    #[test]
    fn a_boundary_host_never_uses_a_vault_item() {
        let (_dir, store) = temp_store();
        let cred = vault_credential(&store);
        assert_eq!(vault_item(&store, &host("boundary", Some(&cred.id))), None);
        assert_eq!(vault_item(&store, &host("spice", Some(&cred.id))), None);
    }

    /// A key credential that also names an item (a hand edit: the store
    /// refuses to save one) signs in with its key, never offering the vault
    /// password as the key's passphrase.
    #[test]
    fn a_key_credential_with_a_vault_signs_in_with_its_key() {
        use remote_core::options::{SshAuthKind, SshOptions};
        let (dir, store) = temp_store();
        hand_written_row(&dir, "key-1", "ssh-key", Some("/keys/k"));
        let ssh = host("ssh", Some("key-1"));
        assert_eq!(vault_item(&store, &ssh), None);
        let cred = crate::linked_credential(&store, &ssh).unwrap().unwrap();
        let mut options = SshOptions::default();
        cred.apply_ssh_options(&mut options);
        assert_eq!(options.auth, SshAuthKind::KeyFile);
        assert_eq!(options.key_path.as_deref(), Some("/keys/k"));
    }

    fn target(scheme: Option<&str>, address: &str, port: Option<u16>) -> VaultTarget {
        VaultTarget {
            scheme: scheme.map(str::to_string),
            address: address.into(),
            port,
        }
    }

    #[test]
    fn a_uri_names_its_host_whatever_its_scheme() {
        let cases = [
            ("rdp://srv01:3390", target(Some("rdp"), "srv01", Some(3390))),
            (
                "ssh://Box.Example.com",
                target(Some("ssh"), "Box.Example.com", None),
            ),
            (
                "HTTPS://portal.example.com/login?next=/",
                target(Some("https"), "portal.example.com", None),
            ),
            (
                "vnc://10.0.0.7:5901",
                target(Some("vnc"), "10.0.0.7", Some(5901)),
            ),
            ("srv02", target(None, "srv02", None)),
            ("srv02:2222", target(None, "srv02", Some(2222))),
            ("  srv03.corp  ", target(None, "srv03.corp", None)),
        ];
        for (uri, want) in cases {
            assert_eq!(VaultTarget::parse(uri), Some(want), "{uri}");
        }
    }

    #[test]
    fn bracketed_ipv6_userinfo_paths_and_bad_ports_are_read() {
        assert_eq!(
            VaultTarget::parse("ssh://[fe80::1]:2222/x"),
            Some(target(Some("ssh"), "fe80::1", Some(2222)))
        );
        assert_eq!(
            VaultTarget::parse("[2001:db8::7]"),
            Some(target(None, "2001:db8::7", None))
        );
        assert_eq!(
            VaultTarget::parse("2001:db8::7"),
            Some(target(None, "2001:db8::7", None)),
            "a bare IPv6 address has no port"
        );
        assert_eq!(
            VaultTarget::parse("ssh://alice:p@ss@box.example:22"),
            Some(target(Some("ssh"), "box.example", Some(22))),
            "user info goes, up to the last @"
        );
        assert_eq!(
            VaultTarget::parse("https://host#frag"),
            Some(target(Some("https"), "host", None))
        );
        for bad in [
            "srv:0",
            "srv:65536",
            "srv:http",
            "srv:+80",
            "srv:",
            "[fe80::1]x",
            "[fe80::1",
        ] {
            assert_eq!(VaultTarget::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn app_and_hostless_uris_are_no_target() {
        let long = format!("https://{}.example", "a".repeat(600));
        for uri in [
            "",
            "   ",
            "androidapp://com.example.app",
            "IOSAPP://com.example.app",
            "https://",
            "https:///path",
            "user@",
            "two words",
            long.as_str(),
        ] {
            assert_eq!(VaultTarget::parse(uri), None, "{uri}");
        }
    }

    fn near(address: &str, port: Option<u16>) -> VaultNear {
        VaultNear {
            address: address.into(),
            port,
        }
    }

    #[test]
    fn host_comparison_ignores_case_and_a_trailing_dot() {
        let t = target(None, "Srv01.Corp.Example.", None);
        assert_eq!(host_rank(&t, &near("srv01.corp.example", None)), Some(1));
        assert_eq!(host_rank(&t, &near(" SRV01.corp.example ", None)), Some(1));
        assert_eq!(
            host_rank(&t, &near("srv01", None)),
            None,
            "no short name folding"
        );
        let v6 = target(None, "fe80::1", Some(22));
        assert_eq!(host_rank(&v6, &near("[fe80::1]", Some(22))), Some(0));
        // The host's port unknown: any port in the URI is as good as the same.
        assert_eq!(host_rank(&v6, &near("fe80::1", None)), Some(0));
        assert_eq!(host_rank(&v6, &near("fe80::1", Some(2222))), Some(2));
    }

    fn item(id: &str, targets: Vec<VaultTarget>) -> VaultItem {
        VaultItem {
            id: id.into(),
            name: id.into(),
            username: None,
            targets,
            matches_host: false,
        }
    }

    fn ids(items: &[VaultItem]) -> Vec<&str> {
        items.iter().map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn items_rank_same_port_then_no_port_then_other_port_and_keep_order() {
        let items = vec![
            item("other-host", vec![target(None, "elsewhere", Some(3389))]),
            item("other-port", vec![target(Some("rdp"), "srv", Some(3390))]),
            item("no-port-a", vec![target(Some("https"), "SRV", None)]),
            item("same", vec![target(Some("rdp"), "srv", Some(3389))]),
            item("none", vec![]),
            item("no-port-b", vec![target(None, "srv.", None)]),
            item(
                "best-of-two",
                vec![
                    target(None, "srv", Some(1)),
                    target(None, "srv", Some(3389)),
                ],
            ),
        ];
        let got = rank_near(items, Some(&near("srv", Some(3389))), false);
        assert_eq!(
            ids(&got),
            [
                "same",
                "best-of-two",
                "no-port-a",
                "no-port-b",
                "other-port",
                "other-host",
                "none"
            ]
        );
        let matched: Vec<bool> = got.iter().map(|i| i.matches_host).collect();
        assert_eq!(matched, [true, true, true, true, true, false, false]);
    }

    #[test]
    fn only_matches_drops_the_rest() {
        let items = vec![
            item("other-host", vec![target(None, "elsewhere", None)]),
            item("same", vec![target(None, "srv", None)]),
            item("none", vec![]),
        ];
        let got = rank_near(items.clone(), Some(&near("srv", None)), true);
        assert_eq!(ids(&got), ["same"]);
        assert!(got[0].matches_host);

        // With no host to rank by, nothing is ranked or dropped.
        let got = rank_near(items, None, true);
        assert_eq!(ids(&got), ["other-host", "same", "none"]);
        assert!(got.iter().all(|i| !i.matches_host));
    }

    #[test]
    fn results_are_cut_after_ranking() {
        let items: Vec<VaultItem> = (0..60)
            .map(|n| {
                let host = if n == 55 { "srv" } else { "elsewhere" };
                item(&format!("item-{n}"), vec![target(None, host, None)])
            })
            .collect();
        let got = rank_near(items.clone(), Some(&near("srv", None)), false);
        assert_eq!(got.len(), MAX_RESULTS);
        assert_eq!(got[0].id, "item-55", "the match survives the cut");
        assert_eq!(rank_near(items, None, false).len(), MAX_RESULTS);
    }

    #[test]
    fn a_vault_login_fills_the_slots_its_protocol_reads() {
        let rdp = login(Some("alice"), Some("pw")).into_stored(ProtocolKind::Rdp);
        assert_eq!(rdp.rdp_user.as_deref(), Some("alice"));
        assert_eq!(rdp.rdp_password.as_deref(), Some("pw"));
        assert_eq!(rdp.rdp_domain, None);
        assert_eq!(rdp.vnc_password, None);

        let ssh = login(Some("ops"), Some("pw")).into_stored(ProtocolKind::Ssh);
        assert_eq!(ssh.ssh_user.as_deref(), Some("ops"));
        assert_eq!(ssh.ssh_password.as_deref(), Some("pw"));
        assert_eq!(ssh.ssh_passphrase, None);

        let vnc = login(Some("godwin"), Some("pw")).into_stored(ProtocolKind::Vnc);
        assert_eq!(vnc.vencrypt_user.as_deref(), Some("godwin"));
        assert_eq!(vnc.vencrypt_pass.as_deref(), Some("pw"));
        assert_eq!(vnc.vnc_password.as_deref(), Some("pw"));
        assert!(vnc.has_for(ProtocolKind::Vnc));
    }

    /// The name is handed on as the item has it. Splitting it is the RDP
    /// core's job, where a name with a domain of its own keeps that domain
    /// whatever the profile's settings say; a domain split off here would be
    /// a stored one, and the profile's configured domain overrides those.
    #[test]
    fn an_rdp_name_is_passed_whole_with_no_domain_of_its_own_slot() {
        for name in [
            r"CORP\alice",
            "alice@corp.example",
            r".\Administrator",
            "alice",
        ] {
            let got = login(Some(name), Some("pw")).into_stored(ProtocolKind::Rdp);
            assert_eq!(got.rdp_user.as_deref(), Some(name));
            assert_eq!(got.rdp_domain, None, "{name}");
            assert_eq!(got.rdp_password.as_deref(), Some("pw"));
        }
    }

    #[test]
    fn blank_vault_fields_are_absent_rather_than_empty() {
        let got = login(Some("  "), Some("")).into_stored(ProtocolKind::Ssh);
        assert_eq!(got.ssh_user, None);
        assert_eq!(got.ssh_password, None);
    }

    #[test]
    fn debug_never_prints_a_vault_login() {
        let shown = format!("{:?}", login(Some("alice"), Some("hunter2")));
        assert!(!shown.contains("alice"));
        assert!(!shown.contains("hunter2"));
    }

    #[test]
    fn a_vault_ref_round_trips_in_camel_case() {
        let item = item_ref();
        let json = serde_json::to_string(&item).unwrap();
        assert!(
            json.contains(r#""itemId""#) && json.contains(r#""itemName""#),
            "camelCase, as the webview writes it: {json}"
        );
        assert_eq!(serde_json::from_str::<VaultRef>(&json).unwrap(), item);

        // The name is display only, so a reference without one still reads.
        let bare: VaultRef =
            serde_json::from_str(r#"{"provider":"bitwarden","itemId":"abc"}"#).unwrap();
        assert_eq!(bare.item_name, None);
    }

    #[test]
    fn ip_addresses_compare_in_their_canonical_spelling() {
        assert!(same_host("FE80:0::1", "[fe80::1]"));
        assert!(same_host("2001:db8:0:0:0:0:0:7", "2001:db8::7"));
        assert!(same_host("Srv.Example.", "srv.example"));
        assert!(!same_host("10.0.0.7", "10.0.0.70"));
        assert!(!same_host("", ""));
        assert!(!same_host("  ", "[]"));
    }

    #[test]
    fn unlock_input_is_wiped_and_never_printed() {
        let typed: HashMap<String, String> =
            [("master-password".to_string(), "hunter2".to_string())].into();
        let input = UnlockInput::from(typed);
        assert_eq!(input.get("master-password"), Some("hunter2"));
        assert_eq!(input.get("other"), None);
        let shown = format!("{input:?}");
        assert!(shown.contains("master-password"), "{shown}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    #[test]
    fn an_unlock_prompt_serializes_for_the_webview() {
        let prompt = UnlockPrompt::Fields(vec![UnlockField {
            id: "master-password".into(),
            label: "Master password".into(),
            kind: UnlockFieldKind::Secret,
        }]);
        assert_eq!(
            serde_json::to_string(&prompt).unwrap(),
            r#"{"kind":"fields","fields":[{"id":"master-password","label":"Master password","kind":"secret"}]}"#
        );
        assert_eq!(
            serde_json::to_string(&UnlockPrompt::Delegated).unwrap(),
            r#"{"kind":"delegated"}"#
        );
        assert_eq!(
            serde_json::to_string(&UnlockFieldKind::FilePath).unwrap(),
            r#""file-path""#
        );
    }
}
