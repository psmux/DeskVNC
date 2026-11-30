//! A downloaded, verified installer waiting for the app to quit or start.
//!
//! The installer is never run while the app is in use, because the app it
//! replaces is the one holding the remote sessions. It runs when the person
//! quits, or at the next start if the app ended some other way (a shutdown,
//! a crash, the task manager). A start that finds the install did not take
//! tries once more and then gives up, so a broken installer can not turn
//! every start into another failed install.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::version;

/// How many starts may try one pending installer before it is dropped.
pub const MAX_ATTEMPTS: u32 = 2;

const PENDING_FILE: &str = "pending.json";
const OUTCOME_FILE: &str = "outcome.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    /// The version the installer installs, without the `v`.
    pub version: String,
    /// The installer, in the updates folder.
    pub installer: PathBuf,
    /// The name it was published under, which is what SHA256SUMS.txt lists.
    pub asset_name: String,
    /// The hash it had when it was verified.
    pub sha256: String,
    /// The signer it had when it was verified.
    pub signer: String,
    /// The release page.
    pub notes_url: String,
    /// Starts that have already run it.
    #[serde(default)]
    pub attempts: u32,
}

/// What happened to the last pending install, for the next look at
/// Preferences: "updated to 0.37.0", or why it was given up.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    #[serde(default)]
    pub installed: Option<String>,
    #[serde(default)]
    pub failed: Option<String>,
}

/// What a start does about a pending install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartAction {
    /// Nothing is pending.
    Nothing,
    /// The running build is that version or newer: it worked. Forget it.
    Installed(String),
    /// Run it now, before any window is in use.
    Install,
    /// It has been tried enough. Forget it and say so.
    GiveUp(String),
}

pub fn on_start(current_version: &str, pending: Option<&Pending>) -> StartAction {
    let Some(p) = pending else {
        return StartAction::Nothing;
    };
    if !version::is_newer(&p.version, current_version) {
        return StartAction::Installed(p.version.clone());
    }
    if p.attempts >= MAX_ATTEMPTS {
        return StartAction::GiveUp(p.version.clone());
    }
    StartAction::Install
}

/// The updates folder, inside the app's data folder.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn load(&self) -> Option<Pending> {
        read_json(&self.dir.join(PENDING_FILE))
    }

    pub fn save(&self, pending: &Pending) -> std::io::Result<()> {
        write_json(&self.dir, PENDING_FILE, pending)
    }

    /// Forget the pending install and delete its installer.
    pub fn clear(&self) {
        if let Some(p) = self.load() {
            // Only a file inside the updates folder is ever deleted.
            if p.installer.starts_with(&self.dir) {
                let _ = std::fs::remove_file(&p.installer);
            }
        }
        let _ = std::fs::remove_file(self.dir.join(PENDING_FILE));
    }

    pub fn outcome(&self) -> Outcome {
        read_json(&self.dir.join(OUTCOME_FILE)).unwrap_or_default()
    }

    pub fn set_outcome(&self, outcome: &Outcome) {
        if let Err(e) = write_json(&self.dir, OUTCOME_FILE, outcome) {
            tracing::warn!(error = %e, "could not record the update outcome");
        }
    }

    /// Settle a start: what to do, with the bookkeeping for it done.
    ///
    /// For `Install` the attempt is counted and saved BEFORE the installer
    /// runs, so an installer that kills the app part way still counts.
    pub fn begin_start(&self, current_version: &str) -> (StartAction, Option<Pending>) {
        let pending = self.load();
        let action = on_start(current_version, pending.as_ref());
        match &action {
            StartAction::Nothing => {}
            StartAction::Installed(v) => {
                self.clear();
                self.set_outcome(&Outcome {
                    installed: Some(v.clone()),
                    failed: None,
                });
            }
            StartAction::GiveUp(v) => {
                self.clear();
                self.set_outcome(&Outcome {
                    installed: None,
                    failed: Some(v.clone()),
                });
            }
            StartAction::Install => {
                if let Some(mut p) = pending.clone() {
                    p.attempts += 1;
                    let _ = self.save(&p);
                    return (action, Some(p));
                }
            }
        }
        (action, pending)
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Written to a temporary name and renamed, so a crash mid write leaves the
/// old file or the new one and never half of either.
fn write_json<T: Serialize>(dir: &Path, name: &str, value: &T) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{name}.tmp"));
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, dir.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(dir: &Path, version: &str) -> Pending {
        Pending {
            version: version.into(),
            installer: dir.join(format!("DeskVNCViewer_{version}_x64-setup.exe")),
            asset_name: format!("DeskVNCViewer_{version}_x64-setup.exe"),
            sha256: "0".repeat(64),
            signer: "CN=Example".into(),
            notes_url: "https://example.com".into(),
            attempts: 0,
        }
    }

    #[test]
    fn decides_what_a_start_does() {
        let d = Path::new("/u");
        assert_eq!(on_start("0.36.9", None), StartAction::Nothing);
        assert_eq!(
            on_start("0.36.9", Some(&pending(d, "0.36.10"))),
            StartAction::Install
        );
        // The install took: the running build is that version, or newer.
        assert_eq!(
            on_start("0.36.10", Some(&pending(d, "0.36.10"))),
            StartAction::Installed("0.36.10".into())
        );
        assert_eq!(
            on_start("0.37.0", Some(&pending(d, "0.36.10"))),
            StartAction::Installed("0.36.10".into())
        );
        let mut tried = pending(d, "0.36.10");
        tried.attempts = MAX_ATTEMPTS;
        assert_eq!(
            on_start("0.36.9", Some(&tried)),
            StartAction::GiveUp("0.36.10".into())
        );
    }

    #[test]
    fn a_failing_installer_is_tried_twice_then_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let p = pending(dir.path(), "0.36.10");
        std::fs::write(&p.installer, b"x").unwrap();
        store.save(&p).unwrap();

        let (a, p1) = store.begin_start("0.36.9");
        assert_eq!(a, StartAction::Install);
        assert_eq!(p1.unwrap().attempts, 1);
        assert_eq!(
            store.load().unwrap().attempts,
            1,
            "the attempt is saved before the installer runs"
        );

        let (a, _) = store.begin_start("0.36.9");
        assert_eq!(a, StartAction::Install);

        let (a, _) = store.begin_start("0.36.9");
        assert_eq!(a, StartAction::GiveUp("0.36.10".into()));
        assert_eq!(store.load(), None);
        assert!(!p.installer.exists(), "the installer is deleted with it");
        assert_eq!(store.outcome().failed.as_deref(), Some("0.36.10"));

        let (a, _) = store.begin_start("0.36.9");
        assert_eq!(a, StartAction::Nothing);
    }

    #[test]
    fn a_start_on_the_new_version_clears_it_and_records_success() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let p = pending(dir.path(), "0.36.10");
        std::fs::write(&p.installer, b"x").unwrap();
        store.save(&p).unwrap();
        let (a, _) = store.begin_start("0.36.10");
        assert_eq!(a, StartAction::Installed("0.36.10".into()));
        assert_eq!(store.load(), None);
        assert!(!p.installer.exists());
        assert_eq!(store.outcome().installed.as_deref(), Some("0.36.10"));
    }

    #[test]
    fn clear_never_deletes_outside_the_updates_folder() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("updates"));
        let mut p = pending(elsewhere.path(), "0.36.10");
        p.installer = elsewhere.path().join("keep.exe");
        std::fs::write(&p.installer, b"x").unwrap();
        store.save(&p).unwrap();
        store.clear();
        assert!(p.installer.exists());
        assert_eq!(store.load(), None);
    }

    #[test]
    fn a_damaged_state_file_reads_as_nothing_pending() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PENDING_FILE), b"{ not json").unwrap();
        let store = Store::new(dir.path());
        assert_eq!(store.load(), None);
        assert_eq!(store.begin_start("0.36.9").0, StartAction::Nothing);
    }
}
