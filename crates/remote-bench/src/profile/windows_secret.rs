use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use vnc_store::{HostProfile, MAX_CREDENTIAL_BLOB, StoredCredentials};
use zeroize::Zeroizing;

fn path(data: &Path, profile: &HostProfile) -> Result<PathBuf> {
    let id = uuid::Uuid::parse_str(&profile.id).context("Invalid benchmark profile ID")?;
    Ok(data
        .join("benchmark-credentials")
        .join(format!("{id}.dpapi")))
}

fn entropy(profile: &HostProfile) -> Vec<u8> {
    format!(
        "DeskVNC benchmark\0{}\0{}\0{}",
        profile.id, profile.address, profile.port
    )
    .into_bytes()
}

pub fn save(data: &Path, profile: &HostProfile, creds: &StoredCredentials) -> Result<()> {
    let bytes = Zeroizing::new(serde_json::to_vec(creds)?);
    ensure!(
        bytes.len() <= MAX_CREDENTIAL_BLOB,
        "Benchmark credential is too large"
    );
    windows_protected_store::save(&path(data, profile)?, &entropy(profile), &bytes)
}

pub fn load(data: &Path, profile: &HostProfile) -> Result<Option<StoredCredentials>> {
    windows_protected_store::load(&path(data, profile)?, &entropy(profile))?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(Into::into))
        .transpose()
}

pub fn remove(data: &Path, profile: &HostProfile) -> Result<()> {
    match fs::remove_file(path(data, profile)?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
