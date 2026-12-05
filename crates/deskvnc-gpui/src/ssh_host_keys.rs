use std::sync::Arc;

use parking_lot::Mutex;
use ssh_transport::HostKeyStore;
use vnc_store::Store;

const KEY: &str = "ssh_host_keys";

pub struct Keys {
    pub pins: Arc<Mutex<HostKeyStore>>,
}

impl gpui::Global for Keys {}

impl Keys {
    pub fn load(store: &Store) -> anyhow::Result<Self> {
        let mut keys: HostKeyStore = store
            .get_setting(KEY)?
            .map(|json| serde_json::from_str(&json))
            .transpose()?
            .unwrap_or_default();
        keys.collapse_duplicates();
        Ok(Self {
            pins: Arc::new(Mutex::new(keys)),
        })
    }

    pub fn contains(&self, host: &str, port: u16) -> bool {
        self.pins.lock().get(host, port).is_some()
    }

    pub fn trust(
        &self,
        store: &Store,
        host: &str,
        port: u16,
        key_type: &str,
        fingerprint: &str,
    ) -> anyhow::Result<()> {
        let mut pins = self.pins.lock();
        if let Some(pin) = pins.get(host, port) {
            anyhow::ensure!(pin.fingerprint == fingerprint, "The SSH host key changed");
            return Ok(());
        }
        let mut next = pins.clone();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        next.trust(host, port, key_type, fingerprint, now);
        store.set_setting(KEY, &serde_json::to_string(&next)?)?;
        *pins = next;
        Ok(())
    }

    pub fn forget(&self, store: &Store, host: &str, port: u16) -> anyhow::Result<()> {
        let mut pins = self.pins.lock();
        let mut next = pins.clone();
        if next.forget(host, port) {
            store.set_setting(KEY, &serde_json::to_string(&next)?)?;
            *pins = next;
        }
        Ok(())
    }
}
