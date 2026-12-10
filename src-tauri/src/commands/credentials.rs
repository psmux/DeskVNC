//! Credential commands.
//!
//! SECURITY INVARIANT (PRD/01 §5, PRD/10): **the webview must never receive a
//! password back.** Passwords flow JS → Rust exactly once, at save time, and
//! are loaded internally (in `session::connect_session`, on a blocking
//! thread) when building `ConnectOptions`. There is deliberately no
//! `get_password` command, and `CredentialStore::load` is never exposed here.
//!
//! Keychain / Secret-Service calls are synchronous, so everything hops to a
//! blocking thread via [`super::blocking`].

use tauri::State;
use vnc_store::StoredCredentials;

use crate::state::AppState;

/// Store credentials for a host, keyed by host id, renaming a host never
/// orphans its credential (PRD/03 §5).
///
/// MERGES field-by-field rather than replacing the blob: only the fields the
/// caller sent (non-null) are overwritten. A host can hold a VNC password
/// *and* an SSH passphrase (used by the Files panel and the SSH tunnel), and
/// they are saved from different places in the UI; replacing wholesale meant
/// saving one silently erased the other. This is the same rule the
/// post-connect save applies (`PendingCredentialSave::merge_into`). Removing
/// credentials is `delete_password`, which drops the whole entry, or with
/// `keep_user_names` only the secrets in it.
///
/// `forget_rdp_password` is the one field level removal, and it exists for
/// the explicit blank of issue #124: a host saved as "this account has no
/// password" whose box is then unticked with nothing typed goes back to
/// having no RDP password saved, so the next connect asks. Absent, which is
/// what every older webview sends, it changes nothing.
#[tauri::command]
pub async fn save_password(
    state: State<'_, AppState>,
    host_id: String,
    creds: StoredCredentials,
    forget_rdp_password: Option<bool>,
) -> Result<(), String> {
    refuse_saved_credential_account(&host_id)?;
    let credentials = state.credentials.clone();
    let store = state.store.clone();
    super::blocking(move || {
        let existing = match credentials.load(&host_id) {
            Ok(existing) => existing.unwrap_or_default(),
            Err(e) => {
                // An unreadable (e.g. locked) store must not eat the new
                // secret; save what was sent rather than failing the dialog.
                tracing::warn!("could not read existing credentials before save: {e}");
                StoredCredentials::default()
            }
        };
        let forget = forget_rdp_password.unwrap_or(false);
        let merged = dialog_write(creds, existing, forget);
        credentials.save(&host_id, &merged)?;
        // The library row carries the flag the editor and the key icon read.
        // Only a successful connect used to set it, so a password saved in
        // the editor came back looking blank the next time it was opened.
        if holds_password(&merged) {
            mark_saved(&store, &host_id, true);
        } else if forget {
            mark_saved(&store, &host_id, false);
        }
        Ok::<(), vnc_store::Error>(())
    })
    .await
}

/// [`merge_dialog_write`], then the RDP password dropped when the editor
/// asked for that and sent no new one.
fn dialog_write(
    creds: StoredCredentials,
    existing: StoredCredentials,
    forget_rdp_password: bool,
) -> StoredCredentials {
    let sent_one = creds.rdp_password.is_some();
    let mut merged = merge_dialog_write(creds, existing);
    if forget_rdp_password && !sent_one {
        merged.rdp_password = None;
    }
    merged
}

/// A saved credential's secret is written only by `save_saved_credential`.
/// The host commands merge a host shaped blob, which has no `secret`, so a
/// host id spelt like a saved credential's account would erase it.
fn refuse_saved_credential_account(host_id: &str) -> Result<(), String> {
    if host_id.starts_with(vnc_store::CREDENTIAL_ACCOUNT_PREFIX) {
        return Err("that is a saved credential, not a host".into());
    }
    Ok(())
}

/// A password of any kind. An SSH key passphrase alone does not count: the
/// key icon has always meant "you will not be asked for a password".
fn holds_password(creds: &StoredCredentials) -> bool {
    creds.vnc_password.is_some()
        || creds.vencrypt_pass.is_some()
        || creds.rdp_password.is_some()
        || creds.ssh_password.is_some()
}

/// Set the library row's `has_password`. A failure here is logged and not
/// returned: the secret itself is already where it belongs.
fn mark_saved(store: &vnc_store::Store, host_id: &str, saved: bool) {
    match store.get_host(host_id) {
        Ok(Some(mut profile)) if profile.has_password != saved => {
            profile.has_password = saved;
            if let Err(e) = store.save_host(&profile) {
                tracing::warn!(host = %host_id, "could not update has_password: {e}");
            }
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(host = %host_id, "could not load host: {e}"),
    }
}

/// The account names saved for a host, so the editor can show them. A user
/// name is not a secret; the passwords beside it still never leave Rust.
#[derive(Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedUserNames {
    pub vnc_user: Option<String>,
    pub rdp_user: Option<String>,
    pub rdp_domain: Option<String>,
    pub ssh_user: Option<String>,
    /// The SSH account a VNC or RDP host's Files panel signs in as (#135).
    pub sftp_user: Option<String>,
    /// The RDP password saved is the explicit blank of issue #124, so the
    /// editor can show its "this account has no password" box ticked. A
    /// choice the person made, not a secret: the blank is the absence of one.
    pub rdp_blank_password: bool,
}

impl From<&StoredCredentials> for SavedUserNames {
    fn from(c: &StoredCredentials) -> Self {
        Self {
            vnc_user: c.vencrypt_user.clone(),
            rdp_user: c.rdp_user.clone(),
            rdp_domain: c.rdp_domain.clone(),
            ssh_user: c.ssh_user.clone(),
            sftp_user: c.sftp_user.clone(),
            rdp_blank_password: c.rdp_password.as_deref() == Some(""),
        }
    }
}

#[tauri::command]
pub async fn saved_user_names(
    state: State<'_, AppState>,
    host_id: String,
) -> Result<SavedUserNames, String> {
    let credentials = state.credentials.clone();
    super::blocking(move || {
        credentials
            .load(&host_id)
            .map(|blob: Option<StoredCredentials>| {
                blob.as_ref().map(SavedUserNames::from).unwrap_or_default()
            })
    })
    .await
}

/// Fill the stored blob in with what the host editor sent.
///
/// Every field is `sent.or(stored)`, and the literal is exhaustive on
/// purpose: adding a credential field to the store breaks this line rather
/// than silently defaulting the new field away, which is what forces a
/// decision about the merge rule here (PRDRDP/08 §3.4).
///
/// `.or` is the rule for THIS caller and not for every caller. This is a
/// dialog write, and a dialog that did not show a field must not erase it.
/// The post-connect save is the other case: it runs after a handshake with a
/// complete set, so it replaces rather than fills in, and it lives in
/// `PendingCredentialSave::merge_into`.
fn merge_dialog_write(creds: StoredCredentials, existing: StoredCredentials) -> StoredCredentials {
    StoredCredentials {
        vnc_password: creds.vnc_password.or(existing.vnc_password),
        vencrypt_user: creds.vencrypt_user.or(existing.vencrypt_user),
        vencrypt_pass: creds.vencrypt_pass.or(existing.vencrypt_pass),
        ssh_passphrase: creds.ssh_passphrase.or(existing.ssh_passphrase),
        rdp_user: creds.rdp_user.or(existing.rdp_user),
        rdp_domain: creds.rdp_domain.or(existing.rdp_domain),
        rdp_password: creds.rdp_password.or(existing.rdp_password),
        ssh_user: creds.ssh_user.or(existing.ssh_user),
        ssh_password: creds.ssh_password.or(existing.ssh_password),
        rdg_password: creds.rdg_password.or(existing.rdg_password),
        sftp_user: creds.sftp_user.or(existing.sftp_user),
        sftp_password: creds.sftp_password.or(existing.sftp_password),
        // Only a saved credential's own entry has one, and this writes a
        // host's: whatever the webview sent here is dropped.
        secret: None,
    }
}

/// Whether a credential exists for this host (drives the key icon in the
/// library). The blob is loaded on the Rust side purely for the existence
/// check, only the boolean crosses the IPC boundary.
///
/// `protocol` narrows the question to "a credential this protocol could
/// use". Without it the answer is "any credential at all", which is what the
/// key icon has always meant and which stays the behaviour when the argument
/// is absent. With two protocols the coarse answer starts lying: a host with
/// only an SSH passphrase, or with only a VNC password on a profile that has
/// since been switched to RDP, would claim to have what it needs.
#[tauri::command]
pub async fn has_password(
    state: State<'_, AppState>,
    host_id: String,
    protocol: Option<vnc_store::ProtocolKind>,
) -> Result<bool, String> {
    let credentials = state.credentials.clone();
    super::blocking(move || {
        credentials
            .load(&host_id)
            .map(|blob| match (blob, protocol) {
                (Some(creds), Some(kind)) => creds.has_for(kind),
                (blob, _) => blob.is_some(),
            })
    })
    .await
}

/// Forget what a host keeps for itself.
///
/// Without `keep_user_names` (what every older webview sends) the whole entry
/// goes. With it, only the secrets go and the account names stay, through
/// [`StoredCredentials::without_secrets`]: the host editor's and the
/// library's "Forget saved password" mean the password, not the user name.
/// An entry left with no name at all is dropped rather than kept empty.
#[tauri::command]
pub async fn delete_password(
    state: State<'_, AppState>,
    host_id: String,
    keep_user_names: Option<bool>,
) -> Result<(), String> {
    refuse_saved_credential_account(&host_id)?;
    let credentials = state.credentials.clone();
    let store = state.store.clone();
    super::blocking(move || {
        forget(&credentials, &host_id, keep_user_names.unwrap_or(false))?;
        // Without this the key icon came back on the next start.
        mark_saved(&store, &host_id, false);
        Ok::<(), vnc_store::Error>(())
    })
    .await
}

/// The store side of [`delete_password`]. A store that cannot be read
/// (locked) is an error here rather than a quiet whole delete: the person
/// asked to keep the names, and failing says so.
fn forget(
    credentials: &vnc_store::CredentialStore,
    host_id: &str,
    keep_user_names: bool,
) -> Result<(), vnc_store::Error> {
    if !keep_user_names {
        return credentials.delete(host_id);
    }
    match credentials
        .load(host_id)?
        .and_then(StoredCredentials::without_secrets)
    {
        Some(names) => credentials.save(host_id, &names),
        None => credentials.delete(host_id),
    }
}

/// Which backend is in use (`"OsKeychain"`, `"EncryptedFile"`, or
/// `"Locked"`), so the UI can explain where secrets live and whether an
/// unlock is needed.
#[tauri::command]
pub async fn credential_backend(
    state: State<'_, AppState>,
) -> Result<vnc_store::CredentialBackend, String> {
    let credentials = state.credentials.clone();
    tokio::task::spawn_blocking(move || credentials.backend())
        .await
        .map_err(|e| e.to_string())
}

/// The event a window hears when a save has to wait for the master password
/// of the encrypted credential file. Payload: `{ "hostId": "..." }`.
pub const CREDENTIAL_STORE_LOCKED: &str = "credential-store-locked";

/// Where secrets live and what the Security preferences and the unlock
/// dialog need to say about it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialStatus {
    pub backend: vnc_store::CredentialBackend,
    /// The encrypted file exists, so unlocking asks for the master password
    /// chosen before rather than for a new one.
    pub vault_exists: bool,
    /// Saves waiting for the unlock.
    pub parked_saves: usize,
}

#[tauri::command]
pub async fn credential_status(state: State<'_, AppState>) -> Result<CredentialStatus, String> {
    let credentials = state.credentials.clone();
    tokio::task::spawn_blocking(move || CredentialStatus {
        backend: credentials.backend(),
        vault_exists: credentials.vault_exists(),
        parked_saves: credentials.parked_saves(),
    })
    .await
    .map_err(|e| e.to_string())
}

/// Unlock the encrypted-file fallback store with the master password, which
/// creates the file the first time. Saves that were waiting for it are
/// written now, and their library rows get the key icon they would have got
/// had the store been open. Returns the host ids written.
/// The master password flows JS → Rust only; nothing secret is returned.
#[tauri::command]
pub async fn unlock_credentials(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    master_password: String,
) -> Result<Vec<String>, String> {
    let credentials = state.credentials.clone();
    let store = state.store.clone();
    let written = super::blocking(move || {
        let written = credentials.unlock_writing_parked(&master_password)?;
        for host_id in &written {
            if let Ok(Some(creds)) = credentials.load(host_id) {
                if holds_password(&creds) {
                    mark_saved(&store, host_id, true);
                }
            }
        }
        Ok::<Vec<String>, vnc_store::Error>(written)
    })
    .await?;
    // The record of added password managers lives in this store too, so the
    // ones a person added are enabled only now.
    super::providers::load(&app);
    Ok(written)
}

// ---- saved credentials (issue #98) -----------------------------------------

/// Every saved credential. Names, user names, domains and key paths only;
/// the password or passphrase never leaves Rust, `hasSecret` says it is there.
#[tauri::command]
pub async fn list_saved_credentials(
    state: State<'_, AppState>,
) -> Result<Vec<vnc_store::CredentialProfile>, String> {
    let store = state.store.clone();
    super::blocking(move || store.list_credentials()).await
}

/// Create or update a saved credential. `secret` is the password or key
/// passphrase; absent or empty keeps the stored one. Every host that names
/// the credential uses the new values on its next connect.
#[tauri::command]
pub async fn save_saved_credential(
    state: State<'_, AppState>,
    credential: vnc_store::CredentialProfile,
    secret: Option<String>,
) -> Result<vnc_store::CredentialProfile, String> {
    let store = state.store.clone();
    let credentials = state.credentials.clone();
    super::blocking(move || {
        vnc_store::save_credential_profile(&store, &credentials, &credential, secret.as_deref())
    })
    .await
}

/// Delete a saved credential. Every host that used it is unlinked; with
/// `keepOnHosts` each first gets its own copy, so it still connects without
/// asking. Returns the ids of the hosts that were unlinked.
#[tauri::command]
pub async fn delete_saved_credential(
    state: State<'_, AppState>,
    credential_id: String,
    keep_on_hosts: bool,
) -> Result<Vec<String>, String> {
    let store = state.store.clone();
    let credentials = state.credentials.clone();
    super::blocking(move || {
        vnc_store::delete_credential_profile(&store, &credentials, &credential_id, keep_on_hosts)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The payload exactly as `vncCredentialPayload` in
    /// `ui/src/lib/hostDraft.ts` sends it over IPC.
    fn sent(json: &str) -> StoredCredentials {
        serde_json::from_str(json).expect("the IPC shape parses")
    }

    #[test]
    fn a_host_write_never_reaches_a_saved_credential() {
        assert!(refuse_saved_credential_account("credential:abc").is_err());
        assert!(refuse_saved_credential_account("8f14e45f-ceea-4f6a-9fa1-2b3c4d5e6f70").is_ok());
        let merged = merge_dialog_write(
            sent(r#"{"vncPassword":"p","secret":"smuggled"}"#),
            StoredCredentials::default(),
        );
        assert_eq!(merged.secret, None);
    }

    #[test]
    fn a_vnc_user_name_from_the_editor_is_stored_beside_its_password() {
        let merged = merge_dialog_write(
            sent(r#"{"vencryptUser":"alex","vencryptPass":"secret"}"#),
            StoredCredentials::default(),
        );
        assert_eq!(merged.vencrypt_user.as_deref(), Some("alex"));
        assert_eq!(merged.vencrypt_pass.as_deref(), Some("secret"));
        assert_eq!(merged.vnc_password, None);
    }

    #[test]
    fn a_user_name_typed_alone_keeps_the_saved_password() {
        let existing = StoredCredentials {
            vnc_password: Some("old".into()),
            ssh_passphrase: Some("key".into()),
            ..Default::default()
        };
        let merged = merge_dialog_write(sent(r#"{"vencryptUser":"alex"}"#), existing);
        assert_eq!(merged.vencrypt_user.as_deref(), Some("alex"));
        assert_eq!(merged.vnc_password.as_deref(), Some("old"));
        assert_eq!(merged.ssh_passphrase.as_deref(), Some("key"));
    }

    #[test]
    fn a_passphrase_alone_is_not_a_saved_password() {
        let key = sent(r#"{"sshPassphrase":"k"}"#);
        assert!(!holds_password(&key));
        assert!(holds_password(&sent(
            r#"{"vencryptUser":"a","vencryptPass":"p"}"#
        )));
        assert!(holds_password(&sent(r#"{"rdpPassword":"p"}"#)));
    }

    #[test]
    fn saved_user_names_carry_no_password() {
        let names = SavedUserNames::from(&sent(
            r#"{"vencryptUser":"alice","vencryptPass":"p","rdpUser":"bob","rdpDomain":"CORP","rdpPassword":"q"}"#,
        ));
        let json = serde_json::to_string(&names).unwrap();
        assert_eq!(
            json,
            r#"{"vncUser":"alice","rdpUser":"bob","rdpDomain":"CORP","sshUser":null,"sftpUser":null,"rdpBlankPassword":false}"#
        );
    }

    /// Issue #124. The editor's "this account has no password" box sends
    /// `rdpPassword: ""`, which is kept as a blank and counts as saved, and
    /// replaces a real password saved before it. Unticking the box with
    /// nothing typed forgets it, so the next connect asks again; unticking it
    /// and typing one stores that one.
    #[test]
    fn an_explicit_blank_rdp_password_is_saved_and_can_be_forgotten() {
        let existing = StoredCredentials {
            rdp_user: Some("alice".into()),
            rdp_password: Some("old".into()),
            rdg_password: Some("gw".into()),
            ..Default::default()
        };
        let blank = dialog_write(sent(r#"{"rdpPassword":""}"#), existing, false);
        assert_eq!(blank.rdp_password.as_deref(), Some(""));
        assert_eq!(blank.rdp_user.as_deref(), Some("alice"));
        assert!(holds_password(&blank));
        assert!(SavedUserNames::from(&blank).rdp_blank_password);

        // A blank box without the tick is still "keep what is saved".
        let kept = dialog_write(sent(r#"{"rdpUser":"alice"}"#), blank.clone(), false);
        assert_eq!(kept.rdp_password.as_deref(), Some(""));

        let forgotten = dialog_write(sent(r#"{"rdpUser":"alice"}"#), blank.clone(), true);
        assert_eq!(forgotten.rdp_password, None);
        assert_eq!(forgotten.rdp_user.as_deref(), Some("alice"));
        assert_eq!(forgotten.rdg_password.as_deref(), Some("gw"));
        assert!(!SavedUserNames::from(&forgotten).rdp_blank_password);

        let replaced = dialog_write(sent(r#"{"rdpPassword":"new"}"#), blank, true);
        assert_eq!(replaced.rdp_password.as_deref(), Some("new"));
        assert!(!SavedUserNames::from(&replaced).rdp_blank_password);
    }

    fn open_store() -> (tempfile::TempDir, vnc_store::CredentialStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = vnc_store::CredentialStore::new_with_file_backend(dir.path().to_path_buf());
        store.unlock("master").unwrap();
        (dir, store)
    }

    #[test]
    fn forgetting_with_names_kept_takes_only_the_secrets() {
        let (_dir, store) = open_store();
        let host = "8f14e45f-ceea-4f6a-9fa1-2b3c4d5e6f70";
        store
            .save(
                host,
                &sent(
                    r#"{"vncPassword":"v","vencryptUser":"alex","vencryptPass":"vp","sshPassphrase":"k",
                        "rdpUser":"bob","rdpDomain":"CORP","rdpPassword":"rp","rdgPassword":"gw",
                        "sshUser":"ops","sshPassword":"sp"}"#,
                ),
            )
            .unwrap();
        forget(&store, host, true).unwrap();
        let left = store.load(host).unwrap().expect("the names stay");
        assert!(!holds_password(&left));
        assert_eq!(left.ssh_passphrase, None);
        assert_eq!(left.rdg_password, None);
        let names = SavedUserNames::from(&left);
        assert_eq!(names.vnc_user.as_deref(), Some("alex"));
        assert_eq!(names.rdp_user.as_deref(), Some("bob"));
        assert_eq!(names.rdp_domain.as_deref(), Some("CORP"));
        assert_eq!(names.ssh_user.as_deref(), Some("ops"));
    }

    #[test]
    fn forgetting_drops_an_entry_with_no_name_left() {
        let (_dir, store) = open_store();
        let host = "host-a";
        store
            .save(host, &sent(r#"{"vncPassword":"v","sshPassphrase":"k"}"#))
            .unwrap();
        forget(&store, host, true).unwrap();
        assert!(store.load(host).unwrap().is_none());
        // Nothing saved at all is not an error.
        forget(&store, "host-none", true).unwrap();
    }

    #[test]
    fn forgetting_without_the_option_still_drops_everything() {
        let (_dir, store) = open_store();
        let host = "host-b";
        store
            .save(host, &sent(r#"{"rdpUser":"bob","rdpPassword":"rp"}"#))
            .unwrap();
        forget(&store, host, false).unwrap();
        assert!(store.load(host).unwrap().is_none());
    }

    #[test]
    fn forgetting_on_a_locked_store_fails_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let store = vnc_store::CredentialStore::new_with_file_backend(dir.path().to_path_buf());
        assert!(forget(&store, "host-c", true).is_err());
    }

    #[test]
    fn a_password_typed_alone_keeps_the_saved_user_name() {
        let existing = StoredCredentials {
            vencrypt_user: Some("alex".into()),
            vencrypt_pass: Some("old".into()),
            ..Default::default()
        };
        let merged = merge_dialog_write(sent(r#"{"vencryptPass":"new"}"#), existing);
        assert_eq!(merged.vencrypt_user.as_deref(), Some("alex"));
        assert_eq!(merged.vencrypt_pass.as_deref(), Some("new"));
    }
}
