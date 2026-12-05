use anyhow::{Context, Result, bail, ensure};
use remote_core::{
    ConnectOptions, PinScheme, ProtocolEvent, ProtocolKind, SessionEvent, SessionState,
    credentials::Credentials, events::MacSessionEvent,
};
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use vnc_store::{
    CertPin, CredentialBackend, CredentialStore, HostProfile, Store, resolve_host_credentials,
};
use zeroize::Zeroizing;

#[cfg(windows)]
mod windows_secret;

fn library() -> Result<Store> {
    let paths = directories::ProjectDirs::from("com", "deskvncviewer", "DeskVNCViewer GPUI")
        .context("No DeskVNC GPUI data directory")?;
    Ok(Store::open(Some(paths.data_dir().to_path_buf()))?)
}

fn host(store: &Store, name: &str) -> Result<HostProfile> {
    let profile = match store.get_host(name)? {
        Some(profile) => profile,
        None => {
            let mut matching = store.list_hosts()?.into_iter().filter(|host| {
                host.protocol_kind() == Some(ProtocolKind::Vnc)
                    && (host.friendly_name.eq_ignore_ascii_case(name)
                        || host.address.eq_ignore_ascii_case(name))
            });
            let profile = matching
                .next()
                .context("VNC profile not found in DeskVNC GPUI")?;
            ensure!(
                matching.next().is_none(),
                "Ambiguous VNC profile name. Use its ID."
            );
            profile
        }
    };
    ensure!(
        profile.protocol_kind() == Some(ProtocolKind::Vnc),
        "Expected a VNC profile"
    );
    Ok(profile)
}

pub fn connection(name: &str) -> Result<ConnectOptions> {
    let store = library()?;
    let profile = host(&store, name)?;
    ensure!(
        !profile.view_only,
        "The benchmark requires a profile that allows input"
    );
    let mut options = ConnectOptions::vnc(&profile.address, profile.port);
    options.cert_pins = store.connection_pins(&profile.address, profile.port)?;
    let security = match profile.security_pref.as_deref() {
        None | Some("auto" | "apple-srp-rsa") if options.cert_pins.apple_rsa.is_some() => {
            "apple-srp-rsa"
        }
        Some("ra2") if options.cert_pins.ra2.is_some() => "ra2",
        Some("ra2-256") if options.cert_pins.ra2.is_some() => "ra2-256",
        _ => bail!(
            "A saved profile needs a pinned Apple RSA/SRP or explicitly selected pinned RSA-AES connection"
        ),
    };
    options.vnc_mut().security_pref = Some(security.into());
    let vault = CredentialStore::new(store.data_dir().to_path_buf());
    #[cfg(windows)]
    if let Some(stored) = windows_secret::load(store.data_dir(), &profile)? {
        options.credentials = stored.into_vnc_credentials(Some(security));
        return Ok(options);
    }
    let stored = resolve_host_credentials(&store, &vault, &profile.id)?
        .context("No saved credentials. Sign in with Remember password in DeskVNC GPUI.")?;
    options.credentials = stored.into_vnc_credentials(Some(security));
    ensure!(
        options
            .credentials
            .password
            .as_ref()
            .is_some_and(|p| !p.is_empty()),
        "No saved VNC password"
    );
    Ok(options)
}

/// Verify an Apple Screen Sharing login using the pinned key or mutual SRP
/// proof. This short-lived session stays in view-only mode.
pub async fn enroll_apple(name: &str, user_file: &Path, password_file: &Path) -> Result<()> {
    let store = library()?;
    let profile = host(&store, name)?;
    ensure!(
        matches!(
            profile.security_pref.as_deref(),
            None | Some("auto" | "apple-srp-rsa")
        ),
        "Enrollment requires Apple RSA/SRP"
    );
    ensure!(
        profile.credential_id.is_none(),
        "This host uses a linked credential profile"
    );
    let vault = CredentialStore::new(store.data_dir().to_path_buf());
    let username = Zeroizing::new(
        std::fs::read_to_string(user_file).context("Read the private username file")?,
    );
    let password = Zeroizing::new(
        std::fs::read_to_string(password_file).context("Read the private password file")?,
    );
    ensure!(
        !username.is_empty() && !password.is_empty(),
        "A username and password are required"
    );
    let mut options = ConnectOptions::vnc(&profile.address, profile.port);
    options.cert_pins = store.connection_pins(&profile.address, profile.port)?;
    let already_pinned = options.cert_pins.apple_rsa.is_some();
    options.vnc_mut().security_pref = Some("apple-srp-rsa".into());
    options.credentials = Credentials::user_pass(username.as_str(), password.as_str());
    options.view_only = true;
    options.reconnect.enabled = false;
    let (tx, mut events) = tokio::sync::mpsc::channel(16);
    let session = vnc_core::Session::spawn("enroll-apple".into(), options, tx);
    let _stop = session.cancel.clone().drop_guard();

    let pin = tokio::time::timeout(Duration::from_secs(30), async {
        let mut pin = None;
        while let Some(event) = events.recv().await {
            match event {
                SessionEvent::CertificatePrompt {
                    fingerprint,
                    subject,
                    is_change: false,
                    scheme: PinScheme::AppleRsa,
                    ..
                } => pin = Some((fingerprint, subject)),
                SessionEvent::CertificatePrompt { .. } => bail!("Server key verification failed"),
                SessionEvent::CredentialsRequired(_) => {
                    bail!("The Mac rejected the supplied credentials")
                }
                SessionEvent::Protocol(ProtocolEvent::MacSession(
                    MacSessionEvent::Choose { .. } | MacSessionEvent::Waiting { .. },
                )) => {
                    bail!("The Mac requires choosing or approving a screen-sharing session")
                }
                SessionEvent::StateChanged(SessionState::Connected) => return Ok(pin),
                SessionEvent::StateChanged(SessionState::Disconnected { reason, .. }) => {
                    bail!("{reason}")
                }
                _ => {}
            }
        }
        bail!("The Mac closed the connection before enrollment")
    })
    .await
    .context("Timed out verifying the Mac login")??;
    session.shutdown();

    ensure!(
        already_pinned || pin.is_some(),
        "The Mac did not provide a verified host key"
    );
    if let Some((fingerprint, subject)) = pin {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
        store.save_cert_pin(&CertPin {
            host: profile.address.clone(),
            port: profile.port,
            scheme: PinScheme::AppleRsa.as_str().into(),
            sha256_spki: fingerprint,
            subject,
            first_trusted_at: now,
            last_seen_at: now,
            security_type: None,
        })?;
    }
    let save_to_keychain = || -> vnc_store::Result<()> {
        if vault.backend() != CredentialBackend::OsKeychain {
            return Err(vnc_store::Error::Locked);
        }
        let mut stored = Zeroizing::new(vault.load(&profile.id)?.unwrap_or_default());
        stored.set_vnc_credential(Some(username.as_str()), password.as_str());
        vault.save(&profile.id, &stored)
    };
    match save_to_keychain() {
        Ok(()) => {
            store.set_host_has_password(&profile.id)?;
            #[cfg(windows)]
            windows_secret::remove(store.data_dir(), &profile)?;
            println!("Verified the Apple RSA/SRP login and saved it in the OS keychain.");
        }
        #[cfg(windows)]
        Err(vnc_store::Error::Locked) => {
            let mut stored = Zeroizing::new(vnc_store::StoredCredentials::default());
            stored.set_vnc_credential(Some(username.as_str()), password.as_str());
            windows_secret::save(store.data_dir(), &profile, &stored)?;
            println!(
                "Verified the Apple RSA/SRP login and saved it for the benchmark with Windows DPAPI."
            );
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
