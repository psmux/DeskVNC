use gpui::{Context, Window};
use remote_core::{ProtocolKind, SshAuthKind};
use vnc_store::{Error, HostProfile, StoredCredentials};
use zeroize::{Zeroize, Zeroizing};

use super::{overlays::NoticeKind, Library};

#[derive(Default)]
pub(super) struct EditorLogin {
    pub username: String,
    pub domain: String,
    pub password: Zeroizing<String>,
    pub gateway_password: Zeroizing<String>,
    pub tunnel_secret: Zeroizing<String>,
}

impl EditorLogin {
    fn patch(self, host: &HostProfile, ssh_auth: SshAuthKind) -> Option<StoredCredentials> {
        let gateway = (host.protocol_kind() == Some(ProtocolKind::Rdp))
            .then(|| non_empty(&self.gateway_password))
            .flatten();
        let tunnel = matches!(
            host.protocol_kind(),
            Some(ProtocolKind::Rdp | ProtocolKind::Vnc)
        )
        .then(|| non_empty(&self.tunnel_secret))
        .flatten();
        if host.credential_id.is_some() {
            return (gateway.is_some() || tunnel.is_some()).then_some(StoredCredentials {
                rdg_password: gateway,
                ssh_passphrase: tunnel,
                ..StoredCredentials::default()
            });
        }
        let username = non_empty(self.username.trim());
        let domain = non_empty(self.domain.trim());
        let password = non_empty(&self.password);
        if username.is_none()
            && domain.is_none()
            && password.is_none()
            && gateway.is_none()
            && tunnel.is_none()
        {
            return None;
        }
        let mut change = StoredCredentials {
            rdg_password: gateway,
            ssh_passphrase: tunnel,
            ..StoredCredentials::default()
        };
        match host.protocol_kind() {
            Some(ProtocolKind::Vnc) if vnc_takes_username(host) => {
                change.vencrypt_user = username;
                change.vencrypt_pass = password;
            }
            Some(ProtocolKind::Vnc | ProtocolKind::Boundary) => change.vnc_password = password,
            Some(ProtocolKind::Rdp) => {
                change.rdp_user = username;
                change.rdp_domain = domain;
                change.rdp_password = password;
            }
            Some(ProtocolKind::Ssh) => {
                change.ssh_user = username;
                match ssh_auth {
                    SshAuthKind::Password => change.ssh_password = password,
                    SshAuthKind::KeyFile => change.ssh_passphrase = password,
                    _ => {}
                }
            }
            _ => return None,
        }
        Some(change)
    }
}

pub(super) fn vnc_takes_username(host: &HostProfile) -> bool {
    match host.security_pref.as_deref().unwrap_or("auto") {
        "apple-dh" | "apple-srp" | "apple-srp-rsa" | "vencrypt-x509" | "ra2" => true,
        "auto" => host.os_hint.as_deref() == Some("macos"),
        _ => false,
    }
}

impl Library {
    pub(super) fn load_editor_names(
        &self,
        generation: u64,
        host: &HostProfile,
        cx: &mut Context<Self>,
    ) {
        let credentials = self.credential_store.clone();
        let id = host.id.clone();
        let kind = host.protocol_kind();
        cx.spawn(async move |entity, async_cx| {
            let names = async_cx
                .background_executor()
                .spawn(async move {
                    let mut stored = credentials.load(&id).ok().flatten()?;
                    let names = match kind {
                        Some(ProtocolKind::Vnc) => (stored.vencrypt_user.take(), None),
                        Some(ProtocolKind::Rdp) => {
                            (stored.rdp_user.take(), stored.rdp_domain.take())
                        }
                        Some(ProtocolKind::Ssh) => (stored.ssh_user.take(), None),
                        _ => (None, None),
                    };
                    stored.zeroize();
                    Some(names)
                })
                .await;
            let _ = entity.update(async_cx, |view, cx| {
                if let Some(editor) = view.editor.as_mut().filter(|editor| {
                    editor.generation == generation && editor.profile.protocol_kind() == kind
                }) {
                    if let Some((username, domain)) = names {
                        if editor.login.username.is_empty() {
                            editor.login.username = username.unwrap_or_default();
                        }
                        if editor.login.domain.is_empty() {
                            editor.login.domain = domain.unwrap_or_default();
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn save_editor_login(
        &mut self,
        login: EditorLogin,
        host: &HostProfile,
        ssh_auth: SshAuthKind,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut patch) = login.patch(host, ssh_auth) else {
            return;
        };
        let credentials = self.credential_store.clone();
        let store = self.store.clone();
        let host_id = host.id.clone();
        let kind = host.protocol_kind();
        let name = host.friendly_name.clone();
        cx.spawn_in(window, async move |entity, async_cx| {
            let result = async_cx
                .background_executor()
                .spawn(async move {
                    let result = (|| {
                        let mut current = match credentials.load(&host_id) {
                            Ok(current) => current.unwrap_or_default(),
                            Err(Error::Locked) => StoredCredentials::default(),
                            Err(error) => return Err(error),
                        };
                        let merge = |current: &mut Option<String>, patch: &mut Option<String>| {
                            if let Some(value) = patch.take() {
                                current.zeroize();
                                *current = Some(value);
                            }
                        };
                        merge(&mut current.vnc_password, &mut patch.vnc_password);
                        merge(&mut current.vencrypt_user, &mut patch.vencrypt_user);
                        merge(&mut current.vencrypt_pass, &mut patch.vencrypt_pass);
                        merge(&mut current.rdp_user, &mut patch.rdp_user);
                        merge(&mut current.rdp_domain, &mut patch.rdp_domain);
                        merge(&mut current.rdp_password, &mut patch.rdp_password);
                        merge(&mut current.ssh_user, &mut patch.ssh_user);
                        merge(&mut current.ssh_password, &mut patch.ssh_password);
                        merge(&mut current.ssh_passphrase, &mut patch.ssh_passphrase);
                        merge(&mut current.rdg_password, &mut patch.rdg_password);
                        let write = credentials.save(&host_id, &current);
                        let saved = kind.is_some_and(|kind| current.has_for(kind));
                        current.zeroize();
                        write?;
                        if saved {
                            store.set_host_has_password(&host_id)?;
                        }
                        store.get_host(&host_id)
                    })();
                    patch.zeroize();
                    result
                })
                .await;
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    match result {
                        Ok(Some(updated)) => view.publish_host(updated, cx),
                        Ok(None) => {}
                        Err(Error::Locked) => view.credentials_parked(window, cx),
                        Err(error) => view.show_notice(
                            NoticeKind::Error,
                            format!("Saved {name}, but its password could not be saved: {error}"),
                            false,
                            cx,
                        ),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }
}

fn non_empty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}
