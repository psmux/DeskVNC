use std::collections::HashMap;

use gpui::{Context, Task, Window};
use tokio::sync::mpsc;
use tokio_util::sync::{CancellationToken, DropGuard};
use vnc_discovery::{
    DiscoveredHost, Discovery, DiscoveryEvent, HostRegistry, LocalNetwork, OsHint, ScanOptions,
};
use vnc_store::HostProfile;

use super::Library;

pub(super) struct DiscoverySession {
    events: mpsc::Sender<DiscoveryEvent>,
    cancel: CancellationToken,
    _shutdown: DropGuard,
    _consumer: Task<()>,
    browsing: Option<DropGuard>,
    pub scan: Option<ActiveScan>,
    pub security: HashMap<String, String>,
}

pub(super) struct ActiveScan {
    cancel: CancellationToken,
    pub progress: Option<(u32, u32)>,
}

impl ActiveScan {
    pub fn stopping(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

impl Library {
    pub(super) fn start_discovery(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (events, mut incoming) = mpsc::channel(256);
        let cancel = CancellationToken::new();
        let registry = self
            .runtime
            .spawn_blocking(|| HostRegistry::new(LocalNetwork::detect()));
        let consumer = cx.spawn_in(window, async move |entity, async_cx| {
            let Ok(mut registry) = registry.await else {
                return;
            };
            while let Some(event) = incoming.recv().await {
                let events = registry.observe_event(event);
                if events.is_empty() {
                    continue;
                }
                let result = async_cx.update(|_, app| {
                    entity.update(app, |view, cx| {
                        for event in events {
                            view.apply_discovery_event(event);
                        }
                        cx.notify();
                    })
                });
                if !matches!(result, Ok(Ok(()))) {
                    break;
                }
            }
        });
        self.discovery = Some(DiscoverySession {
            events,
            cancel: cancel.clone(),
            _shutdown: cancel.drop_guard(),
            _consumer: consumer,
            browsing: None,
            scan: None,
            security: HashMap::new(),
        });
        self.set_mdns_browsing(self.preference("mdnsEnabled", true));
    }

    pub(super) fn set_mdns_browsing(&mut self, enabled: bool) {
        let Some(discovery) = &mut self.discovery else {
            return;
        };
        if enabled && discovery.browsing.is_none() {
            let _runtime = self.runtime.enter();
            let cancel = discovery.cancel.child_token();
            Discovery::new().browse_mdns(discovery.events.clone(), cancel.clone());
            discovery.browsing = Some(cancel.drop_guard());
        } else if !enabled {
            discovery.browsing = None;
        }
    }

    pub(super) fn start_discovery_scan(&mut self, cx: &mut Context<Self>) {
        self.scan_subnets(Vec::new(), false, cx);
    }

    pub(super) fn scan_subnets(
        &mut self,
        subnets: Vec<vnc_discovery::Subnet>,
        allow_large: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(discovery) = &mut self.discovery else {
            return;
        };
        if discovery.scan.is_some() {
            return;
        }
        if !subnets.is_empty() {
            use vnc_discovery::networks::{judge_ranges, RangeVerdict};
            match judge_ranges(&subnets).0 {
                RangeVerdict::Scan => {}
                RangeVerdict::Confirm if allow_large => {}
                _ => return,
            }
        }
        if let Some(onboarding) = &mut self.onboarding {
            onboarding.ran_discovery = true;
        }
        let events = discovery.events.clone();
        let cancel = discovery.cancel.child_token();
        discovery.scan = Some(ActiveScan {
            cancel: cancel.clone(),
            progress: None,
        });
        let store = self.store.clone();
        self.runtime.spawn(async move {
            let enabled = |key| store.get_setting(key).ok().flatten().as_deref() != Some("false");
            let options = ScanOptions {
                subnets,
                allow_large,
                probe_other_services: enabled("probe_other_services"),
                probe_rdp: enabled("probe_rdp"),
                probe_boundary: enabled("probe_boundary"),
                ..ScanOptions::default()
            };
            if let Err(error) = Discovery::new()
                .scan_subnet(options, events.clone(), cancel)
                .await
            {
                let _ = events.send(DiscoveryEvent::Error(error.to_string())).await;
                let _ = events.send(DiscoveryEvent::ScanComplete { found: 0 }).await;
            }
        });
        cx.notify();
    }

    pub(super) fn stop_scan(&mut self, cx: &mut Context<Self>) {
        if let Some(scan) = self
            .discovery
            .as_ref()
            .and_then(|discovery| discovery.scan.as_ref())
        {
            scan.cancel.cancel();
            cx.notify();
        }
    }

    fn apply_discovery_event(&mut self, event: DiscoveryEvent) {
        match event {
            DiscoveryEvent::Found(host) | DiscoveryEvent::Updated(host) => {
                let profile = discovered_profile(&host);
                if let Some(discovery) = &mut self.discovery {
                    discovery
                        .security
                        .insert(profile.id.clone(), security_label(&host));
                }
                if let Some(existing) = self
                    .catalog
                    .nearby
                    .iter_mut()
                    .find(|row| row.id == profile.id)
                {
                    *existing = profile;
                } else {
                    self.catalog.nearby.push(profile);
                }
            }
            DiscoveryEvent::Lost { address, port } => {
                let key = format!("{address}:{port}");
                self.catalog.nearby.retain(|host| host.id != key);
                if let Some(discovery) = &mut self.discovery {
                    discovery.security.remove(&key);
                }
            }
            DiscoveryEvent::ScanComplete { .. } => {
                if let Some(discovery) = &mut self.discovery {
                    discovery.scan = None;
                }
            }
            DiscoveryEvent::Error(error) => self.error = Some(error),
            DiscoveryEvent::ScanProgress { scanned, total } => {
                if let Some(scan) = self
                    .discovery
                    .as_mut()
                    .and_then(|discovery| discovery.scan.as_mut())
                {
                    scan.progress = Some((scanned, total));
                }
            }
        }
    }
}

fn discovered_profile(host: &DiscoveredHost) -> HostProfile {
    let address = host.address.to_string();
    let mut profile = HostProfile::for_protocol(host.protocol);
    profile.id = format!("{address}:{}", host.port);
    profile.friendly_name = host.hostname.clone().unwrap_or_else(|| address.clone());
    profile.address = match host.boundary_id.as_deref() {
        Some(id)
            if host.protocol == remote_core::ProtocolKind::Boundary
                && id.len() == 64
                && id.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            format!("{}@{address}", id.to_ascii_lowercase())
        }
        _ => address,
    };
    profile.port = host.port;
    profile.server_hint = Some(host.server_label.clone());
    profile.os_hint = Some(
        match vnc_discovery::os_hint(host) {
            OsHint::Windows => "windows",
            OsHint::Mac => "macos",
            OsHint::Linux | OsHint::Raspberry => "linux",
            OsHint::Unknown => "unknown",
        }
        .into(),
    );
    profile.wol_mac = host
        .mac
        .as_deref()
        .map(str::trim)
        .filter(|mac| !mac.is_empty())
        .map(str::to_owned);
    profile
}

fn security_label(host: &DiscoveredHost) -> String {
    if host.protocol == remote_core::ProtocolKind::Boundary {
        return "Encrypted".to_owned();
    }
    if let Some(caps) = &host.rdp {
        if caps.nla {
            return "NLA".to_owned();
        }
        if caps.tls {
            return "TLS".to_owned();
        }
        if caps.standard_only {
            return "Standard RDP".to_owned();
        }
    }
    host.security_types
        .iter()
        .find_map(|value| match value {
            1 => Some("No authentication"),
            2 => Some("VncAuth"),
            5 => Some("RA2"),
            6 => Some("RA2ne"),
            16 => Some("Tight"),
            18 => Some("TLS"),
            19 => Some("VeNCrypt"),
            30 => Some("Apple auth"),
            33 => Some("Apple RSA/SRP"),
            _ => None,
        })
        .map(str::to_owned)
        .or_else(|| host.rfb_version.clone())
        .unwrap_or_else(|| "Security unknown".to_owned())
}
