//! Password manager commands.
//!
//! A saved credential can keep its user name and password in a password
//! manager (Bitwarden today) instead of in DeskVNC. The credential only says
//! which vault item it is.
//!
//! SECURITY INVARIANT, the same one `credentials.rs` holds: **the webview
//! never receives a password.** It can ask which providers exist and what
//! state they are in, unlock one (the master password flows JS → Rust once),
//! and search for an item, which returns ids, names, user names and the
//! machines its URIs name only. The login itself is fetched in Rust by
//! [`linked_credentials`], inside `connect_session`, `files_connect` and the
//! agent sidecar, and goes straight into the connect options.
//!
//! Whether a connect uses a vault item at all is decided first, by
//! [`link_in_effect`]: it does when the host's saved credential is kept in a
//! password manager (`vnc_store::linked_vault_item`).
//!
//! Every provider call runs a child process, so everything hops to a blocking
//! thread via [`super::blocking`].

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, State};
use vnc_store::{
    rank_near, HostProfile, ProtocolKind, ProviderRegistry, ProviderState, StoredCredentials,
    VaultItem, VaultNear, VaultRef,
};

/// The registry, as Tauri managed state. Separate from `AppState` because
/// nothing else in it depends on a password manager, and a headless build of
/// the shell does not need one to exist.
pub struct Providers(pub Arc<ProviderRegistry>);

impl Providers {
    pub fn new() -> Self {
        Self(Arc::new(ProviderRegistry::with_defaults()))
    }
}

impl Default for Providers {
    fn default() -> Self {
        Self::new()
    }
}

/// The event a window hears when a connect needed a password manager that is
/// locked. Payload: `{ "provider": "bitwarden", "name": "Bitwarden" }`.
pub const SECRET_PROVIDER_LOCKED: &str = "secret-provider-locked";

/// The event every window hears when a provider was unlocked or locked here.
/// Payload: `{ "provider": "bitwarden" }`.
///
/// A Tauri event and not a DOM one, because each window is its own webview.
/// An unlock from the master password dialog in a session window has to
/// reach Preferences and the host editor in the main window too, or they
/// would keep saying "locked", with an Unlock button, until opened again.
pub const SECRET_PROVIDERS_CHANGED: &str = "secret-providers-changed";

fn announce_change(app: &AppHandle, provider: &str) {
    let _ = app.emit(
        SECRET_PROVIDERS_CHANGED,
        serde_json::json!({ "provider": provider }),
    );
}

/// One provider, for the list in Preferences and the picker in the editor.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub state: ProviderState,
    pub account: Option<String>,
    pub detail: Option<String>,
}

#[tauri::command]
pub async fn secret_providers(
    providers: State<'_, Providers>,
) -> Result<Vec<ProviderInfo>, String> {
    let registry = providers.0.clone();
    tokio::task::spawn_blocking(move || {
        registry
            .all()
            .iter()
            .map(|provider| {
                let status = provider.status();
                ProviderInfo {
                    id: provider.id().to_string(),
                    name: provider.name().to_string(),
                    state: status.state,
                    account: status.account,
                    detail: status.detail,
                }
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

/// Unlock a provider for this run of the app. The master password flows
/// JS → Rust only; nothing secret is returned.
#[tauri::command]
pub async fn unlock_secret_provider(
    app: AppHandle,
    providers: State<'_, Providers>,
    provider: String,
    master_password: String,
) -> Result<(), String> {
    let registry = providers.0.clone();
    let id = provider.clone();
    super::blocking(move || registry.get(&id)?.unlock(&master_password)).await?;
    announce_change(&app, &provider);
    Ok(())
}

#[tauri::command]
pub async fn lock_secret_provider(
    app: AppHandle,
    providers: State<'_, Providers>,
    provider: String,
) -> Result<(), String> {
    let registry = providers.0.clone();
    let id = provider.clone();
    super::blocking(move || {
        registry.get(&id)?.lock();
        Ok::<(), vnc_store::Error>(())
    })
    .await?;
    announce_change(&app, &provider);
    Ok(())
}

/// Logins matching `query`: id, name, user name and the machines the item's
/// URIs name, never a password. At most [`vnc_store::MAX_RESULTS`].
///
/// With a `near` host (the one being edited), its logins come first and are
/// marked. With no text typed and a `near` host, the host's address is
/// searched and only its logins are returned: the list shown before anything
/// is typed. With neither, nothing is searched and no process starts.
#[tauri::command]
pub async fn search_secret_provider(
    providers: State<'_, Providers>,
    provider: String,
    query: String,
    near: Option<VaultNear>,
) -> Result<Vec<VaultItem>, String> {
    let registry = providers.0.clone();
    super::blocking(move || search_near(&registry, &provider, &query, near)).await
}

/// The body of [`search_secret_provider`], apart from Tauri state.
fn search_near(
    registry: &ProviderRegistry,
    provider: &str,
    query: &str,
    near: Option<VaultNear>,
) -> vnc_store::Result<Vec<VaultItem>> {
    let near = near.and_then(|n| {
        let address = n.address.trim();
        let address = address
            .strip_prefix('[')
            .and_then(|a| a.strip_suffix(']'))
            .unwrap_or(address)
            .trim()
            // `srv.corp.example.` names the same machine as a login for
            // `srv.corp.example`, as ranking already says, but a password
            // manager's text search would not find the one from the other.
            .trim_end_matches('.')
            .trim();
        (!address.is_empty()).then(|| VaultNear {
            address: address.to_string(),
            port: n.port,
        })
    });
    let p = registry.get(provider)?;
    if !query.trim().is_empty() {
        Ok(rank_near(p.search(query)?, near.as_ref(), false))
    } else if let Some(n) = near {
        Ok(rank_near(p.search(&n.address)?, Some(&n), true))
    } else {
        Ok(Vec::new())
    }
}

/// The start of every error [`linked_credentials`] returns.
///
/// A stable symbol, because the webview decides what to do with a failed
/// connect by reading its reason, and these reasons are full of the word
/// "password": without something to key on, a locked vault read as "the
/// server rejected the password", and Reconnect then asked to be prompted,
/// which skips the vault. `diagnose.ts` matches this symbol.
pub const LINK_ERROR: &str = "password-manager-link";

fn link_error(message: impl std::fmt::Display) -> String {
    format!("{LINK_ERROR}: {message}")
}

/// Whether a connect for `profile` signs in with a vault item: its saved
/// credential is kept in a password manager, by the one rule every connect
/// path shares, `vnc_store::linked_vault_item`.
pub(crate) async fn link_in_effect(app: &AppHandle, profile: &HostProfile) -> Result<bool, String> {
    Ok(vault_item(app, profile).await?.is_some())
}

/// The vault item a connect for `profile` signs in with, or `None`.
///
/// A host that names no saved credential never touches the store here. A
/// store error is logged and read as "no vault item": the saved credential is
/// then resolved against the same store by `resolve_host_credentials`, which
/// fails the same way, so the session asks, as it always has. Asking is never
/// signing in as somebody else.
async fn vault_item(app: &AppHandle, profile: &HostProfile) -> Result<Option<VaultRef>, String> {
    if !profile
        .credential_id
        .as_deref()
        .is_some_and(|id| !id.is_empty())
    {
        return Ok(None);
    }
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return Err(link_error("the library is not available"));
    };
    let store = state.store.clone();
    let host = profile.clone();
    match super::blocking(move || vnc_store::linked_vault_item(&store, &host)).await {
        Ok(item) => Ok(item),
        Err(e) => {
            tracing::warn!(
                profile = %profile.id,
                "could not tell whether this host's saved credential is kept in a password manager: {e}"
            );
            Ok(None)
        }
    }
}

/// The sign in a host's vault item holds, as the fields `kind` reads, or
/// `None` for a host whose saved credential is not kept in a password manager
/// (see [`link_in_effect`]).
///
/// An error fails the connect, on purpose. The person chose this item for
/// this credential; falling back to whatever the keychain holds, or to a
/// prompt, would sign in as somebody else or hide that the item is gone. A
/// locked provider is additionally announced to the window that asked, which
/// asks for its master password, so the next attempt goes through.
pub(crate) async fn linked_credentials(
    app: &AppHandle,
    window_label: &str,
    profile: &HostProfile,
    kind: ProtocolKind,
) -> Result<Option<StoredCredentials>, String> {
    let Some(item) = vault_item(app, profile).await? else {
        return Ok(None);
    };
    let Some(providers) = app.try_state::<Providers>() else {
        return Err(link_error(
            "password managers are not available in this build",
        ));
    };
    let registry = providers.0.clone();
    let provider_id = item.provider.clone();
    let fetched = tokio::task::spawn_blocking(move || registry.resolve(&item))
        .await
        .map_err(link_error)?;
    match fetched {
        Ok(login) => Ok(Some(login.into_stored(kind))),
        Err(e) => {
            if let vnc_store::Error::ProviderLocked { provider } = &e {
                // To the window that asked, and only to it: with sessions in
                // windows of their own, a dialog in the library window is a
                // dialog behind the one the person is looking at.
                let _ = app.emit_to(
                    window_label,
                    SECRET_PROVIDER_LOCKED,
                    serde_json::json!({ "provider": provider_id, "name": provider }),
                );
            }
            Err(link_error(e))
        }
    }
}

/// What DeskVNC holds for a host, without the sign in `kind` uses.
///
/// `stored` is what `vnc_store::resolve_host_credentials` returns: the host's
/// own entry with its saved credential written over it, which for a
/// credential kept in a password manager already blanks the sign in. The
/// fields the vault item stands in for are dropped here too, so nothing of
/// another account can show through what the item leaves blank: a vault
/// login `alice` with no domain must not go out as `OLDCORP\alice`, with the
/// domain of an account saved before. What stays is what a vault item has no
/// slot for: an SSH key's passphrase and an RD Gateway's password.
pub(crate) fn without_sign_in(
    mut stored: StoredCredentials,
    kind: ProtocolKind,
) -> StoredCredentials {
    match kind {
        ProtocolKind::Rdp => {
            stored.rdp_user = None;
            stored.rdp_domain = None;
            stored.rdp_password = None;
        }
        ProtocolKind::Ssh => {
            stored.ssh_user = None;
            stored.ssh_password = None;
        }
        _ => {
            stored.vencrypt_user = None;
            stored.vencrypt_pass = None;
            stored.vnc_password = None;
        }
    }
    stored
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the webview is handed about a provider: a state and, at most, an
    /// account name. The shape is asserted because `secretProviders.ts`
    /// reads exactly these keys.
    #[test]
    fn provider_info_is_camel_case_and_holds_no_secret() {
        let info = ProviderInfo {
            id: "bitwarden".into(),
            name: "Bitwarden".into(),
            state: ProviderState::SignedOut,
            account: Some("me@example.com".into()),
            detail: None,
        };
        assert_eq!(
            serde_json::to_string(&info).unwrap(),
            r#"{"id":"bitwarden","name":"Bitwarden","state":"signed-out","account":"me@example.com","detail":null}"#
        );
    }

    /// A linked RDP host must not borrow the domain (or anything else) of
    /// the account DeskVNC saved for it before, and must keep what a vault
    /// item cannot hold.
    #[test]
    fn a_linked_host_keeps_only_what_the_vault_has_no_slot_for() {
        let saved = StoredCredentials {
            rdp_user: Some("bob".into()),
            rdp_domain: Some("OLDCORP".into()),
            rdp_password: Some("old".into()),
            rdg_password: Some("gateway".into()),
            ssh_passphrase: Some("key".into()),
            ..Default::default()
        };
        let base = without_sign_in(saved, ProtocolKind::Rdp);
        assert_eq!(base.rdp_user, None);
        assert_eq!(base.rdp_domain, None);
        assert_eq!(base.rdp_password, None);
        assert_eq!(base.rdg_password.as_deref(), Some("gateway"));
        assert_eq!(base.ssh_passphrase.as_deref(), Some("key"));

        // Laid over that, a vault login with no domain has no domain.
        let linked = vnc_store::VaultLogin {
            username: Some("alice".into()),
            password: Some("new".into()),
        }
        .into_stored(ProtocolKind::Rdp);
        let merged = vnc_store::overlay_credentials(Some(base), &linked);
        assert_eq!(merged.rdp_user.as_deref(), Some("alice"));
        assert_eq!(merged.rdp_domain, None);
        assert_eq!(merged.rdp_password.as_deref(), Some("new"));
        assert_eq!(merged.rdg_password.as_deref(), Some("gateway"));
    }

    #[test]
    fn each_protocol_drops_its_own_sign_in_and_nothing_else() {
        let saved = || StoredCredentials {
            vnc_password: Some("v".into()),
            vencrypt_user: Some("vu".into()),
            vencrypt_pass: Some("vp".into()),
            ssh_user: Some("su".into()),
            ssh_password: Some("sp".into()),
            ssh_passphrase: Some("key".into()),
            rdp_user: Some("ru".into()),
            ..Default::default()
        };
        let ssh = without_sign_in(saved(), ProtocolKind::Ssh);
        assert_eq!((ssh.ssh_user, ssh.ssh_password), (None, None));
        assert_eq!(ssh.ssh_passphrase.as_deref(), Some("key"));
        assert_eq!(ssh.vnc_password.as_deref(), Some("v"));

        let vnc = without_sign_in(saved(), ProtocolKind::Vnc);
        assert_eq!(
            (vnc.vnc_password, vnc.vencrypt_user, vnc.vencrypt_pass),
            (None, None, None)
        );
        assert_eq!(vnc.ssh_user.as_deref(), Some("su"));
        assert_eq!(vnc.rdp_user.as_deref(), Some("ru"));
    }

    /// A provider that counts how often it is searched, and finds two
    /// logins: one for `srv`, one for another machine.
    struct CountingProvider {
        searches: std::sync::Mutex<Vec<String>>,
    }

    impl vnc_store::SecretProvider for CountingProvider {
        fn id(&self) -> &'static str {
            "fake"
        }
        fn name(&self) -> &'static str {
            "Fake"
        }
        fn status(&self) -> vnc_store::ProviderStatus {
            vnc_store::ProviderStatus::new(ProviderState::Ready)
        }
        fn unlock(&self, _: &str) -> vnc_store::Result<()> {
            Ok(())
        }
        fn lock(&self) {}
        fn search(&self, query: &str) -> vnc_store::Result<Vec<VaultItem>> {
            self.searches.lock().unwrap().push(query.to_string());
            let item = |id: &str, host: &str| VaultItem {
                id: id.into(),
                name: id.into(),
                username: None,
                targets: vec![vnc_store::VaultTarget {
                    scheme: None,
                    address: host.into(),
                    port: None,
                }],
                matches_host: false,
            };
            Ok(vec![item("other", "elsewhere"), item("mine", "srv")])
        }
        fn login(&self, _: &str) -> vnc_store::Result<vnc_store::VaultLogin> {
            unreachable!("a search never fetches a login")
        }
    }

    #[test]
    fn a_blank_query_and_no_near_host_searches_nothing() {
        let fake = Arc::new(CountingProvider {
            searches: std::sync::Mutex::new(Vec::new()),
        });
        let registry = ProviderRegistry::new(vec![fake.clone()]);
        let near = |address: &str| {
            Some(VaultNear {
                address: address.into(),
                port: Some(3389),
            })
        };

        assert!(search_near(&registry, "fake", "  ", None)
            .unwrap()
            .is_empty());
        assert!(search_near(&registry, "fake", "", near(" [ ] "))
            .unwrap()
            .is_empty());
        assert!(fake.searches.lock().unwrap().is_empty(), "no process ran");

        // Nothing typed, a host given: its address is searched, and only its
        // logins come back.
        let got = search_near(&registry, "fake", "", near(" [srv] ")).unwrap();
        assert_eq!(fake.searches.lock().unwrap().as_slice(), ["srv"]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, "mine");
        assert!(got[0].matches_host);

        // A host written with a trailing dot is searched without it.
        let got = search_near(&registry, "fake", "", near("srv.")).unwrap();
        assert_eq!(fake.searches.lock().unwrap().last().unwrap(), "srv");
        assert_eq!(got.len(), 1);
        assert!(search_near(&registry, "fake", "", near(" . "))
            .unwrap()
            .is_empty());
        assert_eq!(
            fake.searches.lock().unwrap().len(),
            2,
            "a lone dot searches nothing"
        );

        // Typed: the text is searched, the host's logins first, none dropped.
        let got = search_near(&registry, "fake", "desk", near("srv")).unwrap();
        let ids: Vec<&str> = got.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["mine", "other"]);
        assert_eq!(fake.searches.lock().unwrap().last().unwrap(), "desk");
        assert!(search_near(&registry, "nope", "desk", None).is_err());
    }

    /// `diagnose.ts` keys on this text. Changing it here without changing it
    /// there turns a locked vault back into "incorrect password".
    #[test]
    fn a_link_error_starts_with_the_symbol_the_webview_matches() {
        assert_eq!(LINK_ERROR, "password-manager-link");
        let locked = vnc_store::Error::ProviderLocked {
            provider: "Bitwarden".into(),
        };
        assert_eq!(
            link_error(locked),
            "password-manager-link: Bitwarden is locked; unlock it to use the passwords it holds"
        );
    }
}
