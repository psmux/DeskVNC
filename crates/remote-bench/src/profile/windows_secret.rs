use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{ErrorKind, Read as _, Write as _},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use vnc_store::{HostProfile, MAX_CREDENTIAL_BLOB, StoredCredentials};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};
use zeroize::{Zeroize, Zeroizing};

const MAX_PROTECTED: usize = 16384;

fn path(data: &Path, profile: &HostProfile) -> Result<PathBuf> {
    let id = uuid::Uuid::parse_str(&profile.id).context("Invalid benchmark profile ID")?;
    Ok(data
        .join("benchmark-credentials")
        .join(format!("{id}.dpapi")))
}

fn transform(input: &mut [u8], profile: &HostProfile, protect: bool) -> Result<Zeroizing<Vec<u8>>> {
    let mut entropy = format!(
        "DeskVNC benchmark\0{}\0{}\0{}",
        profile.id, profile.address, profile.port
    )
    .into_bytes();
    let blob = |data: &mut [u8]| CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_mut_ptr(),
    };
    let input = blob(input);
    let entropy = blob(&mut entropy);
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // Both input buffers remain valid for the call. DPAPI owns the output
    // allocation until LocalFree and UI prompts are disabled.
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error())
            .context("Windows DPAPI could not process the benchmark credential");
    }
    // DPAPI allocates cbData bytes. Wipe them before releasing the allocation.
    let mut result = Zeroizing::new(Vec::new());
    if !output.pbData.is_null() {
        unsafe {
            let bytes = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
            result.extend_from_slice(bytes);
            bytes.zeroize();
            LocalFree(output.pbData.cast());
        }
    }
    Ok(result)
}

pub fn save(data: &Path, profile: &HostProfile, creds: &StoredCredentials) -> Result<()> {
    let path = path(data, profile)?;
    let mut encoded = Zeroizing::new(serde_json::to_vec(creds)?);
    ensure!(
        encoded.len() <= MAX_CREDENTIAL_BLOB,
        "Benchmark credential is too large"
    );
    let protected = transform(&mut encoded, profile, true)?;
    let directory = path
        .parent()
        .context("Missing benchmark credential directory")?;
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(&protected)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn load(data: &Path, profile: &HostProfile) -> Result<Option<StoredCredentials>> {
    let file = match fs::File::open(path(data, profile)?) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut encoded = Vec::new();
    file.take((MAX_PROTECTED + 1) as u64)
        .read_to_end(&mut encoded)?;
    ensure!(
        encoded.len() <= MAX_PROTECTED,
        "Invalid benchmark credential size"
    );
    let plaintext = transform(&mut encoded, profile, false)?;
    Ok(Some(serde_json::from_slice(&plaintext)?))
}

pub fn remove(data: &Path, profile: &HostProfile) -> Result<()> {
    match fs::remove_file(path(data, profile)?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
