//! `SHA256SUMS.txt`, as `sha256sum` writes it, and checking a file against it.

use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ChecksumError {
    #[error("{0} is not listed in SHA256SUMS.txt")]
    NotListed(String),
    #[error("{0} is listed more than once in SHA256SUMS.txt, with different hashes")]
    Ambiguous(String),
    #[error("the SHA-256 of {name} is {actual}, and SHA256SUMS.txt says {expected}")]
    Mismatch {
        name: String,
        expected: String,
        actual: String,
    },
    #[error("could not read the file: {0}")]
    Io(String),
}

/// The hash listed for `name`, lower case.
///
/// Lines are `<64 hex>  <name>` or `<64 hex> *<name>` (binary mode), and a
/// name may carry a leading `./`. Lines that are not of that shape are
/// skipped. The same name listed twice with two different hashes is refused
/// outright, since there is no telling which one was meant.
pub fn expected_hash(sums: &str, name: &str) -> Result<String, ChecksumError> {
    let mut found: Option<String> = None;
    for line in sums.lines() {
        let line = line.trim_end_matches('\r');
        let Some((hash, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let file = rest.trim_start();
        let file = file.strip_prefix('*').unwrap_or(file);
        let file = file.strip_prefix("./").unwrap_or(file);
        if file != name {
            continue;
        }
        let hash = hash.to_ascii_lowercase();
        match &found {
            Some(prev) if *prev != hash => return Err(ChecksumError::Ambiguous(name.into())),
            _ => found = Some(hash),
        }
    }
    found.ok_or_else(|| ChecksumError::NotListed(name.into()))
}

/// The SHA-256 of a file, lower case hex.
pub fn sha256_file(path: &Path) -> Result<String, ChecksumError> {
    let mut file = std::fs::File::open(path).map_err(|e| ChecksumError::Io(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| ChecksumError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Check a downloaded file against the sums file, by the name it was
/// published under.
pub fn verify_file(path: &Path, name: &str, sums: &str) -> Result<String, ChecksumError> {
    let expected = expected_hash(sums, name)?;
    verify_hash(path, name, &expected)
}

/// Check a file against a hash already taken from a sums file.
pub fn verify_hash(path: &Path, name: &str, expected: &str) -> Result<String, ChecksumError> {
    let actual = sha256_file(path)?;
    if actual != expected.to_ascii_lowercase() {
        return Err(ChecksumError::Mismatch {
            name: name.into(),
            expected: expected.into(),
            actual,
        });
    }
    Ok(actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    // sha256("hello\n")
    const HELLO: &str = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03";

    fn sums() -> String {
        format!(
            "{}  DeskVNC-Support-Windows.zip\n{HELLO}  DeskVNCViewer_0.36.10_x64-setup.exe\r\n\
             not a line\n{}  ./DeskVNCViewer_0.36.10_amd64.deb\n{} *DeskVNCViewer_0.36.10_x64_en-US.msi\n",
            "9f6ab7978e0dcbab2add2f9f72928c32d186499341fea472338bf399e325965d",
            "e8eff4ffcab651fe971f572534086c4c54a6cc80c43fc75fa5d24dc6786c7582",
            "BB702A608F0CAA97215B3B9AFABEF707FF7BD443B9DBBC2DFAE325A669113723",
        )
    }

    #[test]
    fn finds_the_hash_for_a_name() {
        let s = sums();
        assert_eq!(
            expected_hash(&s, "DeskVNCViewer_0.36.10_x64-setup.exe").unwrap(),
            HELLO
        );
        assert_eq!(
            expected_hash(&s, "DeskVNCViewer_0.36.10_amd64.deb").unwrap(),
            "e8eff4ffcab651fe971f572534086c4c54a6cc80c43fc75fa5d24dc6786c7582"
        );
        // Binary mode marker, and upper case hex, are both read.
        assert_eq!(
            expected_hash(&s, "DeskVNCViewer_0.36.10_x64_en-US.msi").unwrap(),
            "bb702a608f0caa97215b3b9afabef707ff7bd443b9dbbc2dfae325a669113723"
        );
    }

    #[test]
    fn a_missing_name_is_an_error_not_a_pass() {
        assert_eq!(
            expected_hash(&sums(), "DeskVNCViewer_0.36.11_x64-setup.exe"),
            Err(ChecksumError::NotListed(
                "DeskVNCViewer_0.36.11_x64-setup.exe".into()
            ))
        );
        assert!(matches!(
            expected_hash("", "x"),
            Err(ChecksumError::NotListed(_))
        ));
        // A prefix of a listed name is not that name.
        assert!(matches!(
            expected_hash(&sums(), "DeskVNCViewer_0.36.10_x64"),
            Err(ChecksumError::NotListed(_))
        ));
    }

    #[test]
    fn two_different_hashes_for_one_name_are_refused() {
        let s = format!("{HELLO}  a.exe\n{}  a.exe\n", "0".repeat(64));
        assert_eq!(
            expected_hash(&s, "a.exe"),
            Err(ChecksumError::Ambiguous("a.exe".into()))
        );
        // The same line twice is fine.
        let s = format!("{HELLO}  a.exe\n{HELLO}  a.exe\n");
        assert_eq!(expected_hash(&s, "a.exe").unwrap(), HELLO);
    }

    #[test]
    fn verifies_a_file_and_rejects_a_changed_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.exe");
        std::fs::write(&path, b"hello\n").unwrap();
        let s = sums();
        assert_eq!(
            verify_file(&path, "DeskVNCViewer_0.36.10_x64-setup.exe", &s).unwrap(),
            HELLO
        );

        std::fs::write(&path, b"hellO\n").unwrap();
        let err = verify_file(&path, "DeskVNCViewer_0.36.10_x64-setup.exe", &s).unwrap_err();
        assert!(matches!(err, ChecksumError::Mismatch { .. }), "{err:?}");

        let gone = dir.path().join("missing.exe");
        assert!(matches!(
            verify_hash(&gone, "x", HELLO),
            Err(ChecksumError::Io(_))
        ));
    }
}
