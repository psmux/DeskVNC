use gpui::Window;
use remote_core::{credentials::Credentials, ConnectOptions, ProtocolKind, QualityPreset};
use vnc_store::{HostProfile, RdpSettings, Store, StoredCredentials};
use zeroize::Zeroize;

pub(super) fn quick_vnc(host: impl Into<String>, port: u16) -> ConnectOptions {
    let mut options = ConnectOptions::vnc(host, port);
    options.vnc_mut().auto_screen_mode = true;
    options
}

pub(super) fn host_options(
    profile: &HostProfile,
    window: &Window,
    store: &Store,
) -> anyhow::Result<ConnectOptions> {
    let mut options = match profile.protocol_kind() {
        Some(ProtocolKind::GameStream) => {
            gamestream_options(&profile.address, profile.port, window)
        }
        Some(ProtocolKind::Vnc) => {
            let mut options = ConnectOptions::vnc(&profile.address, profile.port);
            let vnc = options.vnc_mut();
            vnc.auto_screen_mode = profile.apple_high_performance;
            vnc.security_pref = profile.security_pref.clone();
            vnc.mac_session = remote_core::MacSessionChoice::parse(profile.mac_session.as_deref());
            vnc.lossless_refresh =
                store.get_setting("lossless_refresh")?.as_deref() != Some("false");
            options
        }
        Some(ProtocolKind::Rdp) => {
            let mut options = ConnectOptions::rdp(&profile.address, profile.port);
            let settings = RdpSettings::parse(profile.rdp_settings.as_deref())?.unwrap_or_default();
            let rdp = options.rdp_mut();
            *rdp = settings.options;
            rdp.redirect_clipboard = settings.clipboard;
            prepare_rdp(&mut options, window, store);
            options
        }
        Some(ProtocolKind::Ssh) => {
            let mut options = ConnectOptions::ssh(&profile.address, profile.port);
            let settings =
                vnc_store::SshSettings::parse(profile.ssh_settings.as_deref())?.unwrap_or_default();
            *options.ssh_mut() = settings.options;
            if let Some(credential) = vnc_store::linked_credential(store, profile)? {
                credential.apply_ssh_options(options.ssh_mut());
            }
            options
        }
        Some(ProtocolKind::Boundary) => {
            let mut options = ConnectOptions::boundary(&profile.address);
            options.port = profile.port;
            options
        }
        Some(kind) => anyhow::bail!("{kind} connections are unavailable in this build."),
        None => anyhow::bail!("This build does not support the saved connection protocol."),
    };
    options.quality = match profile.quality_pref.as_str() {
        "high" => QualityPreset::High,
        "medium" => QualityPreset::Medium,
        "low" => QualityPreset::Low,
        "bw" | "black-and-white" => QualityPreset::BlackAndWhite,
        _ => QualityPreset::Auto,
    };
    options.view_only = profile.view_only;
    Ok(options)
}

pub(super) fn gamestream_options(address: &str, port: u16, window: &Window) -> ConnectOptions {
    let size = window.viewport_size();
    let scale = window.scale_factor();
    let mut options = ConnectOptions::gamestream(address, port);
    if f32::from(size.width) * scale > 1280. && f32::from(size.height) * scale > 720. {
        options.protocol = remote_core::options::ProtocolOptions::GameStream(
            remote_core::options::GameStreamResolution::FullHd,
        );
    }
    options
}

pub(super) fn prepare_rdp(options: &mut ConnectOptions, window: &Window, store: &Store) {
    let size = window.viewport_size();
    let pixel_ratio = window.scale_factor();
    let width = (f32::from(size.width) * pixel_ratio)
        .round()
        .clamp(1., f32::from(u16::MAX)) as u16;
    let height = (f32::from(size.height) * pixel_ratio)
        .round()
        .clamp(1., f32::from(u16::MAX)) as u16;
    let address = options.host.clone();
    let rdp = options.rdp_mut();
    rdp.server_name.get_or_insert(address);
    rdp.window_size = Some((width, height));
    rdp.local_scale = remote_core::RdpOptions::scale_for_pixel_ratio(f64::from(pixel_ratio));
    rdp.license_dir = Some(store.data_dir().join("rdp-licences"));
}

pub(super) fn apply_stored(options: &mut ConnectOptions, mut stored: StoredCredentials) {
    options.credentials = if options.kind() == ProtocolKind::Rdp {
        let rdp = options.rdp_mut();
        let domain = rdp
            .domain
            .clone()
            .filter(|value| !value.is_empty())
            .or_else(|| stored.rdp_domain.take());
        if let Some(gateway) = rdp
            .gateway
            .as_mut()
            .filter(|gateway| gateway.separate_credentials)
        {
            gateway.password = stored.rdg_password.take();
        }
        Credentials {
            username: stored.rdp_user.take(),
            domain,
            password: stored.rdp_password.take(),
        }
    } else if let Some(ssh) = options.ssh_options() {
        Credentials {
            username: stored.ssh_user.take(),
            domain: None,
            password: match ssh.auth {
                remote_core::SshAuthKind::Password => stored.ssh_password.take(),
                remote_core::SshAuthKind::KeyFile => stored.ssh_passphrase.take(),
                _ => stored.ssh_password.take(),
            },
        }
    } else if options.kind() == ProtocolKind::Boundary {
        Credentials {
            username: None,
            domain: None,
            password: stored
                .vnc_password
                .take()
                .or_else(|| stored.vencrypt_pass.take()),
        }
    } else {
        let password_only = options
            .vnc_options()
            .and_then(|vnc| vnc.security_pref.as_deref())
            == Some("vncauth");
        if password_only {
            Credentials {
                username: None,
                domain: None,
                password: stored
                    .vnc_password
                    .take()
                    .or_else(|| stored.vencrypt_pass.take()),
            }
        } else {
            Credentials {
                username: stored.vencrypt_user.take(),
                domain: None,
                password: stored
                    .vencrypt_pass
                    .take()
                    .or_else(|| stored.vnc_password.take()),
            }
        }
    };
    stored.zeroize();
}
