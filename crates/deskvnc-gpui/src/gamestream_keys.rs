use anyhow::Result;
use gamestream_core::PairingStore;
use zeroize::Zeroizing;

pub struct Keys;

impl PairingStore for Keys {
    fn load(&self, account: &str) -> Result<Option<Zeroizing<String>>> {
        match keyring::Entry::new("DeskVNC GameStream", account)?.get_password() {
            Ok(raw) => Ok(Some(Zeroizing::new(raw))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn save(&self, account: &str, identity: &str) -> Result<()> {
        keyring::Entry::new("DeskVNC GameStream", account)?.set_password(identity)?;
        Ok(())
    }
}
