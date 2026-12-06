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

#[cfg(feature = "h264")]
mod compare_decoders;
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
    saved_connection(name, true)
}

fn saved_connection(name: &str, sends_input: bool) -> Result<ConnectOptions> {
    let store = library()?;
    let profile = host(&store, name)?;
    ensure!(
        !sends_input || !profile.view_only,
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

/// Exercise the negotiated Apple media mode through the shared framebuffer.
#[cfg(feature = "h264")]
pub async fn high_performance(name: &str, move_pointer: bool, compare: bool) -> Result<()> {
    let mut options = saved_connection(name, move_pointer)?;
    ensure!(
        options
            .vnc_options()
            .and_then(|v| v.security_pref.as_deref())
            == Some("apple-srp-rsa"),
        "An enrolled Apple Screen Sharing profile is required"
    );
    options.view_only = !move_pointer;
    options.reconnect.enabled = false;
    options.vnc_mut().apple_high_performance = true;
    options.vnc_mut().apple_avc_only = compare;
    let (tx, mut events) = tokio::sync::mpsc::channel(16);
    let session = vnc_core::Session::spawn("apple-media-probe".into(), options, tx);
    let _stop = session.cancel.clone().drop_guard();
    let mut desktop = remote_video_render::SoftwareDesktop::new(true);
    let started = tokio::time::Instant::now();
    let mut deadline = started + Duration::from_secs(30);
    let mut frames = 0u64;
    let mut painted_strips = 0u64;
    let mut first_display = 0u8;
    let mut confirmed_hevc = false;
    let mut sample = compare.then(compare_decoders::Sample::default);
    let (mut reports, mut requests) = (0, 0);
    let (mut reordered, mut gaps, mut waits) = (0, 0, 0);
    let mut decode = Duration::ZERO;
    let mut move_at = None;
    let mut target = None;
    let mut before = Vec::new();
    let mut region_changed = false;
    let mut echoed = false;
    loop {
        let event = match tokio::time::timeout_at(move_at.unwrap_or(deadline), events.recv()).await
        {
            Err(_) if move_at.take().is_some() => {
                let fb = desktop.framebuffer();
                let (x, y) = (fb.width() / 3, fb.height() / 3);
                before = cursor_patch(fb, x, y);
                session
                    .send(remote_core::ClientCommand::Pointer {
                        x,
                        y,
                        button_mask: 0,
                    })
                    .await?;
                target = Some((x, y));
                println!("Sent one pointer move to ({x}, {y}) backing pixels.");
                continue;
            }
            Err(_) if frames > 0 || (confirmed_hevc && first_display == 15) => break,
            Err(_) => bail!("Timed out waiting for the first decoded picture"),
            Ok(None) => bail!("The Mac closed the media session"),
            Ok(Some(event)) => event,
        };
        match event {
            SessionEvent::DesktopResize { width, height } => desktop.resize(width, height)?,
            SessionEvent::FramebufferUpdate { rects, .. } => {
                let update = desktop.apply(&rects);
                ensure!(
                    !update.h264_disabled,
                    "The viewer could not decode the negotiated H.264 stream"
                );
                let fb = desktop.framebuffer();
                let strip_height = (fb.height() / 4).next_multiple_of(16);
                let mut new_strips = 0;
                let was_complete = first_display == 15;
                if strip_height > 0 && update.changed {
                    for r in &rects {
                        let y = r.rect.y;
                        let index = y / strip_height;
                        if matches!(r.payload, remote_core::RectPayload::Rgba(_))
                            && r.rect.x == 0
                            && r.rect.width == fb.width()
                            && y < fb.height()
                            && y % strip_height == 0
                            && index < 4
                            && r.rect.height == strip_height.min(fb.height() - y)
                        {
                            first_display |= 1 << index;
                            new_strips += 1;
                        }
                    }
                }
                painted_strips += new_strips;
                if update.h264_painted || new_strips > 0 {
                    if let Some(sample) = &mut sample {
                        sample.observe(&rects);
                    }
                    if (update.h264_painted && frames == 0)
                        || (!was_complete && first_display == 15)
                    {
                        let fb = desktop.framebuffer();
                        println!(
                            "Decoded the first complete High Performance {} display, {}x{}, {:.2}s from connect.",
                            if update.h264_painted { "H.264" } else { "HEVC" },
                            fb.width(),
                            fb.height(),
                            started.elapsed().as_secs_f64()
                        );
                        deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                        if move_pointer {
                            move_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
                        }
                    }
                    if let Some((x, y)) = target {
                        let after = cursor_patch(desktop.framebuffer(), x, y);
                        let changed = after
                            .iter()
                            .zip(&before)
                            .filter(|(a, b)| a.abs_diff(**b) > 40)
                            .count();
                        region_changed |= changed >= 40;
                    }
                    frames += u64::from(update.h264_painted);
                    decode += update.media_decode;
                }
            }
            SessionEvent::CursorPosition { x, y } => echoed |= target == Some((x, y)),
            SessionEvent::Stats(stats) => {
                if let Some(media) = stats.apple_media {
                    confirmed_hevc |= media.hevc;
                    reordered += media.hevc_reordered_packets;
                    gaps += media.hevc_reorder_failures;
                    waits += media.hevc_decode_queue_waits;
                    reports += media.rate_reports;
                    requests += media.keyframe_requests;
                }
            }
            SessionEvent::StateChanged(SessionState::Disconnected { reason, .. })
            | SessionEvent::Error(reason) => bail!("{reason}"),
            SessionEvent::CredentialsRequired(_) => bail!("The saved credentials were rejected"),
            SessionEvent::CertificatePrompt { .. } => {
                bail!("The Mac's identity requires verification in DeskVNC")
            }
            SessionEvent::Protocol(ProtocolEvent::MacSession(
                MacSessionEvent::Choose { .. } | MacSessionEvent::Waiting { .. },
            )) => bail!("The Mac requires choosing or approving a screen-sharing session"),
            _ => {}
        }
    }
    if move_pointer {
        println!(
            "Cursor position echoed by the Mac: {echoed}. Target region changed after move: {region_changed}."
        );
    }
    if frames == 0 {
        println!(
            "{painted_strips} HEVC strip updates painted in the observation, {requests} keyframe requests."
        );
    } else {
        println!(
            "{frames} pictures painted in a 10-second observation, {:.2} ms mean media decode per picture.",
            decode.as_secs_f64() * 1000.0 / frames as f64
        );
    }
    session.shutdown();
    if let Some(sample) = sample {
        println!(
            "Completed statistics intervals: {reports} RCTL reports, {requests} keyframe requests, {reordered} packets reordered, {gaps} reorder windows lost, {waits} decode queue waits."
        );
        sample.compare()?;
    }
    Ok(())
}

#[cfg(feature = "h264")]
fn cursor_patch(fb: &remote_video_render::Framebuffer, x: u16, y: u16) -> Vec<u8> {
    let mut pixels = Vec::new();
    for row in y..y.saturating_add(40).min(fb.height()) {
        let start = usize::from(row) * usize::from(fb.width()) + usize::from(x);
        let width = usize::from(fb.width().saturating_sub(x).min(40));
        pixels.extend_from_slice(&fb.as_rgba()[start * 4..(start + width) * 4]);
    }
    pixels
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
