#![cfg(windows)]
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::{ErrorKind, Read as _, Write as _},
    path::Path,
    ptr::{null, null_mut},
};

use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};
use zeroize::{Zeroize, Zeroizing};

const MAX_PROTECTED: usize = 16384;

fn transform(input: &mut [u8], entropy: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(
        entropy.len() <= u32::MAX as usize,
        "Credential scope is too large"
    );
    let mut entropy = entropy.to_vec();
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
            .context("Windows DPAPI could not process the credential");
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

pub fn save(path: &Path, entropy: &[u8], bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() <= 8192, "Credential is too large");
    let protected = transform(&mut Zeroizing::new(bytes.to_vec()), entropy, true)?;
    let directory = path.parent().context("Missing credential directory")?;
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(&protected)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn load(path: &Path, entropy: &[u8]) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut encoded = Vec::new();
    file.take((MAX_PROTECTED + 1) as u64)
        .read_to_end(&mut encoded)?;
    ensure!(encoded.len() <= MAX_PROTECTED, "Invalid credential size");
    Ok(Some(transform(&mut encoded, entropy, false)?))
}
