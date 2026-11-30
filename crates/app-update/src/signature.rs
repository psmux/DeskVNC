//! Authenticode: is a file signed, does Windows trust the signature, and who
//! signed it.
//!
//! The signer an installer has to match is the one on the running
//! `deskvncviewer.exe`, read from that file at run time. So a build signed by
//! whoever builds DeskVNC accepts installers signed by the same subject, an
//! unsigned build (a hand build, a fork, a CI artifact) accepts none and
//! offers the release page instead, and no certificate subject is written
//! into the source.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum SignatureError {
    #[error("Authenticode signatures can only be checked on Windows")]
    Unsupported,
    #[error("the file has no Authenticode signature")]
    NotSigned,
    #[error("Windows does not trust the file's signature (0x{0:08X})")]
    Untrusted(u32),
    #[error("the signature names no signing certificate")]
    NoSigner,
    #[error("signed by \"{actual}\", and this app is signed by \"{expected}\"")]
    SignerMismatch { expected: String, actual: String },
    #[error("this build of DeskVNCViewer is not signed, so there is nothing to compare an installer's signature with")]
    RunningBuildUnsigned,
    #[error("{0}")]
    Io(String),
}

/// The file whose signer an installer has to match: the running executable.
///
/// A build made with `DESKVNC_UPDATE_TEST_SIGNER_FROM` set at COMPILE time
/// reads it from that path instead. That exists only so an unsigned test
/// build can be pointed at a real, signed installer to rehearse an update.
/// The release workflow never sets it, and it cannot be set on an installed
/// app at run time.
pub fn trust_anchor() -> Result<PathBuf, SignatureError> {
    if let Some(path) = option_env!("DESKVNC_UPDATE_TEST_SIGNER_FROM") {
        return Ok(PathBuf::from(path));
    }
    std::env::current_exe().map_err(|e| SignatureError::Io(e.to_string()))
}

/// The subject an installer must be signed by.
pub fn expected_subject() -> Result<String, SignatureError> {
    match signer_subject(&trust_anchor()?) {
        Ok(s) => Ok(s),
        Err(SignatureError::NotSigned)
        | Err(SignatureError::Untrusted(_))
        | Err(SignatureError::NoSigner) => Err(SignatureError::RunningBuildUnsigned),
        Err(e) => Err(e),
    }
}

/// Whether two subjects are the same signer. Exact, apart from surrounding
/// space: `CN=A, O=B` and `CN=A, O=B, L=C` are different subjects.
pub fn same_subject(expected: &str, actual: &str) -> bool {
    let (e, a) = (expected.trim(), actual.trim());
    !e.is_empty() && e == a
}

/// Check that `path` carries a signature Windows trusts, made by `expected`.
pub fn verify_signed_by(path: &Path, expected: &str) -> Result<String, SignatureError> {
    let actual = signer_subject(path)?;
    if same_subject(expected, &actual) {
        Ok(actual)
    } else {
        Err(SignatureError::SignerMismatch {
            expected: expected.trim().into(),
            actual,
        })
    }
}

/// The subject of the certificate that signed `path`, as an X.500 string
/// (`CN=..., O=..., C=...`), once Windows has checked the signature and its
/// chain. Revocation is not checked over the network, so this works offline;
/// a timestamped signature stays valid after its certificate expires.
#[cfg(windows)]
pub fn signer_subject(path: &Path) -> Result<String, SignatureError> {
    win::signer_subject(path)
}

#[cfg(not(windows))]
pub fn signer_subject(path: &Path) -> Result<String, SignatureError> {
    let _ = path;
    Err(SignatureError::Unsupported)
}

#[cfg(windows)]
mod win {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Win32::Security::Cryptography::{
        CertNameToStrW, CERT_X500_NAME_STR, X509_ASN_ENCODING,
    };
    use windows_sys::Win32::Security::WinTrust::{
        WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO,
        WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE,
        WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };

    use super::SignatureError;

    const TRUST_E_NOSIGNATURE: u32 = 0x800B_0100;
    const TRUST_E_SUBJECT_FORM_UNKNOWN: u32 = 0x800B_0003;
    const TRUST_E_PROVIDER_UNKNOWN: u32 = 0x800B_0001;

    pub fn signer_subject(path: &Path) -> Result<String, SignatureError> {
        if !path.is_file() {
            return Err(SignatureError::Io(format!(
                "{} is not a file",
                path.display()
            )));
        }
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut file = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: wide.as_ptr(),
            hFile: std::ptr::null_mut(),
            pgKnownSubject: std::ptr::null_mut(),
        };
        let mut data = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            dwStateAction: WTD_STATEACTION_VERIFY,
            dwProvFlags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
            ..Default::default()
        };
        data.Anonymous.pFile = &mut file;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;

        // SAFETY: `data` and `file` outlive both calls, `wide` is a NUL
        // terminated path that outlives them too, and the state handle the
        // first call opens is closed by the second whatever happened.
        let status = unsafe {
            WinVerifyTrust(
                std::ptr::null_mut(),
                &mut action,
                (&mut data as *mut WINTRUST_DATA).cast(),
            )
        } as u32;
        let result = if status == 0 {
            // SAFETY: the state data is valid until the CLOSE call below.
            unsafe { subject_from_state(&data) }
        } else if matches!(
            status,
            TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN
        ) {
            Err(SignatureError::NotSigned)
        } else {
            Err(SignatureError::Untrusted(status))
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        // SAFETY: as above.
        unsafe {
            WinVerifyTrust(
                std::ptr::null_mut(),
                &mut action,
                (&mut data as *mut WINTRUST_DATA).cast(),
            );
        }
        result
    }

    /// SAFETY: `data` must hold the state of a successful VERIFY call that
    /// has not been closed yet.
    unsafe fn subject_from_state(data: &WINTRUST_DATA) -> Result<String, SignatureError> {
        unsafe {
            let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
            if prov.is_null() {
                return Err(SignatureError::NoSigner);
            }
            let signer = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
            if signer.is_null() || (*signer).csCertChain == 0 || (*signer).pasCertChain.is_null() {
                return Err(SignatureError::NoSigner);
            }
            // Element 0 of the chain is the certificate that signed.
            let cert = (*(*signer).pasCertChain).pCert;
            if cert.is_null() || (*cert).pCertInfo.is_null() {
                return Err(SignatureError::NoSigner);
            }
            let name = &(*(*cert).pCertInfo).Subject;
            let len = CertNameToStrW(
                X509_ASN_ENCODING,
                name,
                CERT_X500_NAME_STR,
                std::ptr::null_mut(),
                0,
            );
            if len <= 1 {
                return Err(SignatureError::NoSigner);
            }
            let mut buf = vec![0u16; len as usize];
            let written = CertNameToStrW(
                X509_ASN_ENCODING,
                name,
                CERT_X500_NAME_STR,
                buf.as_mut_ptr(),
                len,
            );
            let end = (written as usize).saturating_sub(1).min(buf.len());
            Ok(String::from_utf16_lossy(&buf[..end]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_compare_exactly() {
        let a = "CN=Open Source Developer, O=Example, C=US";
        assert!(same_subject(a, a));
        assert!(same_subject(a, &format!(" {a} ")));
        assert!(!same_subject(
            a,
            "CN=Open Source Developer, O=Example, L=Somewhere, C=US"
        ));
        assert!(!same_subject(
            a,
            "cn=open source developer, o=example, c=us"
        ));
        // Nothing expected matches nothing, never everything.
        assert!(!same_subject("", ""));
        assert!(!same_subject("  ", a));
    }

    #[cfg(not(windows))]
    #[test]
    fn off_windows_nothing_counts_as_signed() {
        let exe = std::env::current_exe().unwrap();
        assert_eq!(signer_subject(&exe), Err(SignatureError::Unsupported));
        assert_eq!(
            verify_signed_by(&exe, "CN=x"),
            Err(SignatureError::Unsupported)
        );
        assert_eq!(expected_subject(), Err(SignatureError::Unsupported));
    }

    #[cfg(windows)]
    mod windows {
        use super::super::*;

        /// The test binary itself is not signed.
        #[test]
        fn an_unsigned_exe_is_refused() {
            let exe = std::env::current_exe().unwrap();
            assert_eq!(signer_subject(&exe), Err(SignatureError::NotSigned));
            assert_eq!(
                verify_signed_by(&exe, "CN=anyone"),
                Err(SignatureError::NotSigned)
            );
        }

        #[test]
        fn a_file_that_is_not_a_program_is_refused() {
            let dir = tempfile::tempdir().unwrap();
            let f = dir.path().join("setup.exe");
            std::fs::write(&f, b"MZ but not really").unwrap();
            assert!(matches!(
                signer_subject(&f),
                Err(SignatureError::NotSigned) | Err(SignatureError::Untrusted(_))
            ));
            assert!(matches!(
                signer_subject(&dir.path().join("gone.exe")),
                Err(SignatureError::Io(_))
            ));
        }

        /// The cases that need a real signed file run when one is named in
        /// `DESKVNC_SIGNED_SAMPLE` (a released `deskvncviewer.exe` or setup
        /// exe): its signer is read, a different expected signer is refused,
        /// and a copy with one byte changed fails the signature check.
        #[test]
        fn a_signed_file_is_read_and_a_changed_copy_is_refused() {
            let Ok(sample) = std::env::var("DESKVNC_SIGNED_SAMPLE") else {
                eprintln!("DESKVNC_SIGNED_SAMPLE is not set, skipping");
                return;
            };
            let sample = std::path::PathBuf::from(sample);
            let subject = signer_subject(&sample).expect("the sample is signed");
            assert!(subject.contains("CN="), "{subject}");
            assert_eq!(verify_signed_by(&sample, &subject).unwrap(), subject);
            assert!(matches!(
                verify_signed_by(&sample, "CN=Somebody Else"),
                Err(SignatureError::SignerMismatch { .. })
            ));

            let dir = tempfile::tempdir().unwrap();
            let copy = dir.path().join("changed.exe");
            let mut bytes = std::fs::read(&sample).unwrap();
            // Inside the code, well clear of the headers and the signature.
            let at = bytes.len() / 3;
            bytes[at] ^= 0xFF;
            std::fs::write(&copy, &bytes).unwrap();
            assert!(
                matches!(
                    signer_subject(&copy),
                    Err(SignatureError::Untrusted(_)) | Err(SignatureError::NotSigned)
                ),
                "a changed file still verified"
            );
        }
    }
}
