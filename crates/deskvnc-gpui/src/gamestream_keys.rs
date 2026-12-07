use anyhow::Result;
use gamestream_core::PairingStore;
use zeroize::Zeroizing;

pub struct Keys {
    #[cfg(windows)]
    directory: std::path::PathBuf,
}

impl Keys {
    pub fn new(_data_dir: &std::path::Path) -> Self {
        Self {
            #[cfg(windows)]
            directory: _data_dir.join("gamestream-pairings"),
        }
    }

    #[cfg(windows)]
    fn path(&self, account: &str) -> std::path::PathBuf {
        let hash = ring::digest::digest(&ring::digest::SHA256, account.as_bytes());
        self.directory.join(format!("{}.dpapi", hex::encode(hash)))
    }
}

impl PairingStore for Keys {
    fn load(&self, account: &str) -> Result<Option<Zeroizing<String>>> {
        #[cfg(windows)]
        if let Some(raw) = windows_protected_store::load(&self.path(account), account.as_bytes())? {
            return Ok(Some(Zeroizing::new(std::str::from_utf8(&raw)?.to_owned())));
        }
        match keyring::Entry::new("DeskVNC GameStream", account)?.get_password() {
            Ok(raw) => Ok(Some(Zeroizing::new(raw))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn save(&self, account: &str, identity: &str) -> Result<()> {
        #[cfg(windows)]
        windows_protected_store::save(
            &self.path(account),
            account.as_bytes(),
            identity.as_bytes(),
        )?;
        #[cfg(not(windows))]
        keyring::Entry::new("DeskVNC GameStream", account)?.set_password(identity)?;
        Ok(())
    }
}
