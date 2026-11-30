//! Running a verified installer, Windows only.
//!
//! The NSIS installer the release ships (`DeskVNCViewer_<v>_x64-setup.exe`)
//! is a per user install. Started with `/S /UPDATE` it installs silently into
//! the folder the last install recorded in the registry, keeps the shortcuts
//! as they are, leaves the app's data alone, and closes a running
//! `deskvncviewer.exe` of this user first. `/R` starts the app again once it
//! is done. Its file list includes the `dvv.exe` sidecar, which it writes
//! beside the app, so MCP configurations that name that path keep working.
//!
//! What it can not do is overwrite a `dvv.exe` that is running, and an agent's
//! MCP server is exactly that, often for days. NSIS in silent mode then skips
//! the file and the agents keep the old one. Windows does allow a running
//! program to be renamed, so before the installer starts a busy `dvv.exe` is
//! renamed aside and a copy put back in its place. The installer replaces the
//! copy; the running servers carry on from the renamed file until their agent
//! restarts them, and the next start of the app deletes the leftovers it can.

use std::path::{Path, PathBuf};

use crate::pending::Pending;

/// Sidecars installed beside the app that may be running during an install.
pub const SIDECARS: &[&str] = &["dvv.exe"];

/// Why this install can or can not update itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Support {
    /// A per user NSIS install on Windows.
    Nsis,
    /// Windows, but installed from the MSI, or a build run from a folder.
    WindowsOther,
    /// macOS or Linux, which update through their own channels.
    OtherPlatform,
}

/// Decide from what is next to the executable. The NSIS install writes
/// `uninstall.exe` beside the app; the MSI and a build folder have none.
pub fn classify(is_windows: bool, has_nsis_uninstaller: bool) -> Support {
    match (is_windows, has_nsis_uninstaller) {
        (false, _) => Support::OtherPlatform,
        (true, true) => Support::Nsis,
        (true, false) => Support::WindowsOther,
    }
}

/// The folder the running app is installed in.
pub fn install_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(Path::to_path_buf)
}

pub fn support() -> Support {
    let has = install_dir().is_some_and(|d| d.join("uninstall.exe").is_file());
    classify(cfg!(windows), has)
}

/// The name a busy sidecar is renamed to.
pub fn aside_name(sidecar: &str, stamp: u64) -> String {
    format!("{sidecar}.old-{stamp}")
}

/// Whether a file name is one of those renamed copies.
pub fn is_aside_name(sidecar: &str, file_name: &str) -> bool {
    file_name
        .strip_prefix(sidecar)
        .and_then(|r| r.strip_prefix(".old-"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Delete renamed sidecars that are no longer running. One still running
/// can not be deleted and is left for a later start.
pub fn remove_old_sidecars(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if SIDECARS.iter().any(|s| is_aside_name(s, &name))
            && std::fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// Make room for the installer to write each sidecar: a sidecar that is in
/// use is renamed aside and a copy put back under its name. Returns the
/// sidecars that were moved.
pub fn free_busy_sidecars(dir: &Path, stamp: u64) -> Vec<String> {
    let mut moved = Vec::new();
    for sidecar in SIDECARS {
        let path = dir.join(sidecar);
        if !path.is_file() || !is_busy(&path) {
            continue;
        }
        let aside = dir.join(aside_name(sidecar, stamp));
        if let Err(e) = std::fs::rename(&path, &aside) {
            tracing::warn!(error = %e, "could not move {sidecar} aside; the installer may skip it");
            continue;
        }
        // Put a copy back, so the sidecar is there even if the install fails.
        if let Err(e) = std::fs::copy(&aside, &path) {
            tracing::warn!(error = %e, "could not put a copy of {sidecar} back");
        }
        moved.push((*sidecar).to_string());
    }
    moved
}

/// A running program's file can be read but not opened for writing.
fn is_busy(path: &Path) -> bool {
    std::fs::OpenOptions::new().write(true).open(path).is_err()
}

/// The installer's arguments: silent, as an update, and start the app again
/// afterwards when the person was starting or restarting it.
///
/// `app_args` are what the app was started with, handed on through NSIS's
/// `/ARGS` so a start at sign in (`--background`) is still one after the
/// update. NSIS splits its own options on `/`, so an argument holding a slash,
/// a quote or a space is dropped rather than sent mangled.
pub fn installer_args(relaunch: bool, app_args: &[String]) -> String {
    if !relaunch {
        return "/S /UPDATE".into();
    }
    let safe: Vec<&str> = app_args
        .iter()
        .map(String::as_str)
        .filter(|a| {
            !a.is_empty() && !a.contains(['/', '"', '\\']) && !a.contains(char::is_whitespace)
        })
        .collect();
    if safe.is_empty() {
        "/S /UPDATE /R".into()
    } else {
        format!("/S /UPDATE /R /ARGS {}", safe.join(" "))
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InstallError {
    #[error("this install can not update itself")]
    Unsupported,
    #[error("the downloaded installer is gone")]
    Missing,
    #[error("the installer changed since it was checked: {0}")]
    Changed(String),
    #[error("the installer did not start: {0}")]
    Launch(String),
}

/// Check the pending installer once more, as it is on disk now, against the
/// hash and signer it had when it was downloaded and against the signer of
/// the running app.
pub fn recheck(p: &Pending) -> Result<(), InstallError> {
    if !p.installer.is_file() {
        return Err(InstallError::Missing);
    }
    crate::checksum::verify_hash(&p.installer, &p.asset_name, &p.sha256)
        .map_err(|e| InstallError::Changed(e.to_string()))?;
    let expected =
        crate::signature::expected_subject().map_err(|e| InstallError::Changed(e.to_string()))?;
    if !crate::signature::same_subject(&expected, &p.signer) {
        return Err(InstallError::Changed(
            "signed by someone other than this app".into(),
        ));
    }
    crate::signature::verify_signed_by(&p.installer, &expected)
        .map_err(|e| InstallError::Changed(e.to_string()))?;
    Ok(())
}

/// Check it again, free the sidecars and start the installer. The caller
/// exits straight after, since the installer closes the app anyway.
pub fn launch(p: &Pending, relaunch: bool, app_args: &[String]) -> Result<(), InstallError> {
    if support() != Support::Nsis {
        return Err(InstallError::Unsupported);
    }
    recheck(p)?;
    if let Some(dir) = install_dir() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let moved = free_busy_sidecars(&dir, stamp);
        if !moved.is_empty() {
            tracing::info!(?moved, "moved running sidecars aside for the installer");
        }
    }
    start(&p.installer, &installer_args(relaunch, app_args))
}

#[cfg(windows)]
fn start(installer: &Path, args: &str) -> Result<(), InstallError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |s: &std::ffi::OsStr| {
        s.encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let verb = wide(std::ffi::OsStr::new("open"));
    let file = wide(installer.as_os_str());
    let params = wide(std::ffi::OsStr::new(args));
    // ShellExecute rather than CreateProcess, the same as Tauri's own updater:
    // it starts the installer outside this process's job and console, so it
    // keeps running when the app exits under it.
    // SAFETY: every pointer is a NUL terminated UTF-16 string that outlives
    // the call.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if r <= 32 {
        return Err(InstallError::Launch(format!(
            "ShellExecute returned {r}: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
fn start(_installer: &Path, _args: &str) -> Result<(), InstallError> {
    Err(InstallError::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_windows_nsis_install_updates_itself() {
        assert_eq!(classify(true, true), Support::Nsis);
        assert_eq!(classify(true, false), Support::WindowsOther);
        assert_eq!(classify(false, true), Support::OtherPlatform);
        assert_eq!(classify(false, false), Support::OtherPlatform);
    }

    #[test]
    fn the_installer_runs_silently_as_an_update() {
        assert_eq!(installer_args(false, &[]), "/S /UPDATE");
        assert_eq!(installer_args(true, &[]), "/S /UPDATE /R");
        // Quitting never restarts, whatever the app was started with.
        assert_eq!(
            installer_args(false, &["--background".into()]),
            "/S /UPDATE"
        );
        assert_eq!(
            installer_args(true, &["--background".into()]),
            "/S /UPDATE /R /ARGS --background"
        );
        // Anything NSIS would split or misread is left out.
        let odd = [
            "a/b".to_string(),
            "with space".into(),
            "q\"".into(),
            "".into(),
            "--background".into(),
        ];
        assert_eq!(
            installer_args(true, &odd),
            "/S /UPDATE /R /ARGS --background"
        );
    }

    #[test]
    fn recognises_only_its_own_renamed_copies() {
        assert_eq!(aside_name("dvv.exe", 1764400000), "dvv.exe.old-1764400000");
        assert!(is_aside_name("dvv.exe", "dvv.exe.old-1764400000"));
        assert!(!is_aside_name("dvv.exe", "dvv.exe"));
        assert!(!is_aside_name("dvv.exe", "dvv.exe.old-"));
        assert!(!is_aside_name("dvv.exe", "dvv.exe.old-12a"));
        assert!(!is_aside_name("dvv.exe", "deskvncviewer.exe.old-1"));
    }

    #[test]
    fn removes_old_copies_and_leaves_everything_else() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "dvv.exe",
            "dvv.exe.old-1",
            "dvv.exe.old-2",
            "deskvncviewer.exe",
            "notes.old-1",
        ] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        assert_eq!(remove_old_sidecars(dir.path()), 2);
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        assert_eq!(left, vec!["deskvncviewer.exe", "dvv.exe", "notes.old-1"]);
    }

    #[test]
    fn an_idle_sidecar_is_left_where_it_is() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("dvv.exe"), b"x").unwrap();
        assert!(free_busy_sidecars(dir.path(), 7).is_empty());
        assert!(dir.path().join("dvv.exe").is_file());
        assert!(!dir.path().join("dvv.exe.old-7").exists());
    }

    /// A running program is the real case, and Windows is where it differs:
    /// the file can be renamed but not written.
    #[cfg(windows)]
    #[test]
    fn a_running_sidecar_is_moved_aside_and_a_copy_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let src = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap())
            .join("System32\\ping.exe");
        let sidecar = dir.path().join("dvv.exe");
        std::fs::copy(&src, &sidecar).unwrap();
        let mut child = std::process::Command::new(&sidecar)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            child.try_wait().unwrap().is_none(),
            "the stand in sidecar is still running"
        );
        assert!(is_busy(&sidecar));
        assert_eq!(
            free_busy_sidecars(dir.path(), 9),
            vec!["dvv.exe".to_string()]
        );
        assert!(dir.path().join("dvv.exe.old-9").is_file());
        assert!(sidecar.is_file());
        assert!(
            !is_busy(&sidecar),
            "the copy put back is free for the installer"
        );
        // Still running, so the old copy can not go yet.
        assert_eq!(remove_old_sidecars(dir.path()), 0);
        child.kill().unwrap();
        child.wait().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(remove_old_sidecars(dir.path()), 1);
    }
}
