//! Bringing the installed copies of this app up to the one DeskVNC carries.
//!
//! DeskVNC runs the copy inside its package with `--update-installed` when
//! it starts. That copy is the newer program, and it updates each installed
//! copy that is older than itself and never one that is newer:
//!
//! * The person's own copies (Windows: under their local Programs folder;
//!   macOS: DeskVNC Support in Applications or in their own Applications;
//!   Linux: what `--install` put in their data folder) are replaced
//!   directly. Their account may change them, so nothing asks.
//! * On Windows the service's copy under Program Files is only changed by
//!   the service, which runs as SYSTEM. This asks it (see [`serve`]), and it
//!   takes the new program only when Windows trusts its signature, the same
//!   publisher signed both, and it is newer. A service from before this
//!   existed, or an unsigned build, needs an administrator once instead.
//! * The copies only root may change (the macOS login window copy, the
//!   Linux service's copy) need an administrator: they are reported so, and
//!   Set up does it with one prompt, as before.
//!
//! When the copy running for the person is older than the one now
//! installed, the installed copy is started and takes over, by the single
//! instance rule (instance.rs): only one copy ever runs per person.
//!
//! See `boundary_provision::sync` for the files involved.

use anyhow::{Context, Result};
use boundary_provision::{
    instance::{self, version_key},
    sync::{self, Copy, Report, State},
};
use std::path::{Path, PathBuf};
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Says, in the program file, that this version's service updates itself
/// when asked, so DeskVNC knows to ask rather than to need an administrator.
/// `main` refers to it at run time: `#[used]` alone did not keep it in the
/// Windows release build.
#[used]
pub static SELF_UPDATE_MARK: &[u8] = sync::SELF_UPDATE_MARK;

/// How a version compares with this one.
fn compare(version: Option<&str>) -> std::cmp::Ordering {
    // A copy that does not say is from before versions were marked: older.
    version.map_or(std::cmp::Ordering::Less, |v| {
        version_key(v).cmp(&version_key(VERSION))
    })
}

/// Update every installed copy from this one, keep what was done, and
/// return it.
pub fn update_installed() -> Result<Report> {
    let me = std::env::current_exe().context("This app cannot find itself")?;
    let mut copies = Vec::new();
    for (path, role) in own_copies() {
        if !path.is_file() || same(&path, &me) {
            continue;
        }
        copies.push(own(&me, &path, role));
    }
    copies.extend(system_copies(&me));
    let report = Report {
        version: VERSION.to_owned(),
        from: me.clone(),
        at: sync::now(),
        copies,
    };
    take_over_running(&report);
    if let Ok(dir) = boundary_provision::platform::data_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = sync::record(&dir, &report);
        crate::journal::note(
            &dir,
            "unattended.log",
            &format!("from DeskVNC's copy: {}", report.summary()),
        );
    }
    Ok(report)
}

fn same(a: &Path, b: &Path) -> bool {
    boundary_provision::autostart::same_path(a, b)
}

/// The person's own installed copies, with what to call them.
fn own_copies() -> Vec<(PathBuf, &'static str)> {
    let copies = instance::support_copies();
    if cfg!(windows) {
        // The first is the service's, which only it changes.
        copies.into_iter().skip(1).map(|p| (p, "own")).collect()
    } else if cfg!(target_os = "macos") {
        copies
            .into_iter()
            .zip(["Applications", "own Applications"])
            .collect()
    } else {
        copies.into_iter().map(|p| (p, "own")).collect()
    }
}

/// Update one of the person's own copies.
fn own(me: &Path, path: &Path, role: &str) -> Copy {
    let before = instance::support_version(path);
    let mut copy = Copy {
        path: path.to_path_buf(),
        role: role.to_owned(),
        before: before.clone(),
        state: State::Current,
        message: None,
    };
    match compare(before.as_deref()) {
        std::cmp::Ordering::Greater => copy.state = State::Newer,
        std::cmp::Ordering::Equal => copy.state = State::Current,
        std::cmp::Ordering::Less => match replace(me, path) {
            Ok(()) => copy.state = State::Updated,
            Err(error) => {
                let denied = error
                    .chain()
                    .filter_map(|e| e.downcast_ref::<std::io::Error>())
                    .any(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
                copy.state = if denied {
                    State::NeedsAdmin
                } else {
                    State::Failed
                };
                copy.message = Some(if denied {
                    format!(
                        "DeskVNC Support {VERSION} came with DeskVNC, but your account cannot change the copy at {}",
                        path.display()
                    )
                } else {
                    format!("{error:#}")
                });
            }
        },
    }
    copy
}

/// Put this program in the place of the copy at `target`.
fn replace(me: &Path, target: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let bundle = |exe: &Path| {
            exe.ancestors()
                .find(|p| p.extension().is_some_and(|e| e == "app"))
                .map(Path::to_path_buf)
                .context("Not inside an app")
        };
        replace_bundle(&bundle(me)?, &bundle(target)?)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let partial = target.with_file_name(format!(
            ".{}.{}.partial",
            target.file_name().unwrap_or_default().to_string_lossy(),
            std::process::id()
        ));
        let _ = std::fs::remove_file(&partial);
        std::fs::copy(me, &partial).context("Cannot copy the new program")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755))?;
        }
        // Windows does not rename over a running program, but renames the
        // running program itself: move it aside first.
        if cfg!(windows) && target.exists() {
            let aside =
                target.with_file_name(format!("DeskVNC Support.old-{}.exe", std::process::id()));
            if let Err(error) = std::fs::rename(target, &aside) {
                let _ = std::fs::remove_file(&partial);
                return Err(error).context("Cannot move the old program aside");
            }
            if let Err(error) = std::fs::rename(&partial, target) {
                let _ = std::fs::rename(&aside, target);
                let _ = std::fs::remove_file(&partial);
                return Err(error).context("Cannot put the new program in place");
            }
            // Gone now if it was not running; else the next update takes it.
            remove_set_aside(target);
            return Ok(());
        }
        std::fs::rename(&partial, target).inspect_err(|_| {
            let _ = std::fs::remove_file(&partial);
        })?;
        Ok(())
    }
}

/// Delete copies earlier updates moved aside, where they no longer run.
#[cfg(not(target_os = "macos"))]
fn remove_set_aside(target: &Path) {
    let Some(dir) = target.parent() else { return };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("DeskVNC Support.old-") && name.ends_with(".exe") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Copy the app bundle `source` over `target`, beside it first and then
/// renamed into place, so the copy at `target` is never half written.
#[cfg(target_os = "macos")]
fn replace_bundle(source: &Path, target: &Path) -> Result<()> {
    let name = target
        .file_name()
        .context("No name")?
        .to_string_lossy()
        .into_owned();
    let partial = target.with_file_name(format!(".{name}.{}.partial", std::process::id()));
    let aside = target.with_file_name(format!(".{name}.{}.old", std::process::id()));
    let _ = std::fs::remove_dir_all(&partial);
    let copied = std::process::Command::new("/usr/bin/ditto")
        .arg(source)
        .arg(&partial)
        .status()?;
    if !copied.success() {
        let _ = std::fs::remove_dir_all(&partial);
        // ditto says nothing a person can act on; the folder's permission is
        // what stops it nearly always.
        let parent = target.parent().unwrap_or(Path::new("/"));
        let writable = std::fs::metadata(parent).is_ok_and(|m| !m.permissions().readonly());
        return Err(if writable {
            anyhow::anyhow!("Could not copy DeskVNC Support")
        } else {
            anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        });
    }
    // Inside DeskVNC it was opened already; the copy needs no question.
    let _ = std::process::Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(&partial)
        .status();
    std::fs::rename(target, &aside).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&partial);
    })?;
    if let Err(error) = std::fs::rename(&partial, target) {
        let _ = std::fs::rename(&aside, target);
        let _ = std::fs::remove_dir_all(&partial);
        return Err(error.into());
    }
    let _ = std::fs::remove_dir_all(&aside);
    Ok(())
}

/// The copies only the system may change.
fn system_copies(me: &Path) -> Vec<Copy> {
    let mut copies = Vec::new();
    #[cfg(windows)]
    copies.extend(windows_service(me));
    #[cfg(target_os = "macos")]
    if let Some(refresh) = crate::login::refresh() {
        let _ = me;
        copies.push(Copy {
            path: "/Library/Application Support/DeskVNC Support".into(),
            role: "login window".into(),
            before: match &refresh {
                crate::login::Refresh::Update { running } => running.clone(),
                crate::login::Refresh::Move => None,
            },
            state: State::NeedsAdmin,
            message: Some(format!(
                "{}. DeskVNC Support {VERSION} came with DeskVNC; updating the copy at the login window asks for an administrator once",
                refresh.title()
            )),
        });
    }
    #[cfg(target_os = "linux")]
    if let Some(refresh) = crate::login::refresh() {
        let _ = me;
        copies.push(Copy {
            path: crate::service::PROGRAM.into(),
            role: "service".into(),
            before: match &refresh {
                crate::login::Refresh::Update { running } => running.clone(),
                crate::login::Refresh::Move => None,
            },
            state: State::NeedsAdmin,
            message: Some(format!(
                "{}. DeskVNC Support {VERSION} came with DeskVNC; updating the sign in screen service asks for an administrator once",
                refresh.title()
            )),
        });
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    let _ = me;
    copies
}

/// The service's copy under Program Files, updated by asking the service.
#[cfg(windows)]
fn windows_service(me: &Path) -> Option<Copy> {
    let target = crate::login::installed_path().ok()?;
    if !target.is_file() || same(&target, me) {
        return None;
    }
    let before = instance::support_version(&target);
    let mut copy = Copy {
        path: target.clone(),
        role: "service".into(),
        before: before.clone(),
        state: State::Current,
        message: None,
    };
    match compare(before.as_deref()) {
        std::cmp::Ordering::Greater => {
            copy.state = State::Newer;
            return Some(copy);
        }
        std::cmp::Ordering::Equal => return Some(copy),
        std::cmp::Ordering::Less => {}
    }
    let was = before.as_deref().unwrap_or("an older version");
    let admin_once = |why: &str| {
        format!(
            "{why} Updating the DeskVNC Support service from {was} to {VERSION}, which came with DeskVNC, asks for an administrator once"
        )
    };
    copy.state = State::NeedsAdmin;
    if !crate::login::enabled() {
        copy.message = Some(admin_once("The service is not running."));
        return Some(copy);
    }
    if !sync::knows_self_update(&target) {
        copy.message = Some(admin_once(
            "This service is from before DeskVNC could update it. After this once, it updates with DeskVNC.",
        ));
        return Some(copy);
    }
    match ask_service(me) {
        Ok(()) => {
            // In place once the file says the new version.
            let done = instance::wait_for(Duration::from_secs(20), || {
                compare(instance::support_version(&target).as_deref()).is_ge()
            });
            if done {
                copy.state = State::Updated;
            } else {
                copy.state = State::Failed;
                copy.message =
                    Some("The service said it updated, but its program did not change".into());
            }
        }
        Err(why) => copy.message = Some(admin_once(&format!("{why:#}."))),
    }
    Some(copy)
}

/// Ask the service to take `me`, and wait for its answer.
#[cfg(windows)]
fn ask_service(me: &Path) -> Result<()> {
    let dir = boundary_provision::platform::data_dir()?;
    std::fs::create_dir_all(&dir)?;
    let id = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    );
    let request = sync::Request {
        id: id.clone(),
        from: me.to_path_buf(),
        at: sync::now(),
    };
    let path = dir.join(sync::REQUEST);
    let partial = dir.join(format!("{}.{}.partial", sync::REQUEST, std::process::id()));
    std::fs::write(&partial, serde_json::to_vec(&request)?)?;
    std::fs::rename(&partial, &path)?;
    let mut answer = None;
    instance::wait_for(Duration::from_secs(60), || {
        answer = std::fs::read_to_string(dir.join(sync::ANSWERS))
            .ok()
            .and_then(|log| sync::answer_in(&log, &id));
        answer.is_some()
    });
    let _ = std::fs::remove_file(&path);
    let answer = answer.context(
        "The service did not answer. It reads requests only from the account that set it up",
    )?;
    anyhow::ensure!(answer.ok, "{}", answer.message);
    Ok(())
}

/// When the copy running for this person is older than the version now
/// installed, start the installed copy, which takes over. The service on
/// Windows starts it itself as it comes back, with the rights it should
/// have, so it gets a moment to.
fn take_over_running(report: &Report) {
    let Some(running) = instance::running_support() else {
        // None runs: Get help starts one when it needs it.
        return;
    };
    let current = |r: &instance::Copy| compare(Some(&r.version)).is_ge();
    if current(&running) {
        return;
    }
    let service_updated = report
        .copies
        .iter()
        .any(|c| c.role == "service" && c.state == State::Updated);
    if service_updated
        && instance::wait_for(Duration::from_secs(25), || {
            instance::running_support().is_some_and(|r| current(&r))
        })
    {
        return;
    }
    // The most preferred installed copy at this version.
    let Some(installed) = instance::support_copies()
        .into_iter()
        .find(|p| p.is_file() && compare(instance::support_version(p).as_deref()).is_eq())
    else {
        return;
    };
    let _ = sync::launch(&installed, &["--background"], true);
}

/// Answer a request DeskVNC left for the service in `dir`, the data folder
/// of the person who set it up. `true` when the new program is in place and
/// the service should restart. Run as SYSTEM, so the request is read without
/// following a link, and the candidate is first copied beside the service,
/// where only an administrator can change it, and checked there.
#[cfg(windows)]
pub fn serve(dir: &Path, handled: &mut Vec<String>) -> bool {
    let Ok(bytes) = boundary_session::owned::read(&dir.join(sync::REQUEST), 4096) else {
        return false;
    };
    let Ok(request) = serde_json::from_slice::<sync::Request>(&bytes) else {
        return false;
    };
    if handled.contains(&request.id) {
        return false;
    }
    handled.push(request.id.clone());
    // Asked before this service started: the one before it answered.
    if request.at < started() {
        return false;
    }
    let result = take(&request.from);
    let answer = sync::Answer {
        id: request.id,
        ok: result.is_ok(),
        message: match &result {
            Ok(version) => format!("Updated to {version}"),
            Err(error) => format!("{error:#}"),
        },
    };
    let line = format!("update from {}: {}", request.from.display(), answer.message);
    crate::journal::note(dir, "sign-in-screen.log", &line);
    if let (Ok(folder), Ok(json)) = (
        boundary_session::owned::Folder::open(dir),
        serde_json::to_string(&answer),
    ) {
        let _ = folder.append(sync::ANSWERS, &json, 64 * 1024);
    }
    result.is_ok()
}

/// When this process started, in seconds since 1970: when it first asked,
/// which the service does as it starts. Taken at the first request instead,
/// that request looked older than the service and went unanswered.
#[cfg(windows)]
pub fn started() -> u64 {
    static STARTED: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *STARTED.get_or_init(sync::now)
}

/// The largest program taken.
#[cfg(windows)]
const LARGEST: u64 = 512 * 1024 * 1024;

/// Copy `from` beside the service, check it, and put it in place.
#[cfg(windows)]
fn take(from: &Path) -> Result<String> {
    use boundary_platform::secure::{admin_only_folder, signer_of};
    anyhow::ensure!(from.is_absolute(), "Not a full path");
    // A cheap refusal first: nothing is read from a program that is not
    // signed by whoever signed this service.
    let own = signer_of(&std::env::current_exe()?)
        .context("This service is not signed, so it does not update itself")?;
    anyhow::ensure!(
        signer_of(from).as_ref() == Some(&own),
        "The new DeskVNC Support is not signed by the publisher that signed the service, so the service refused it"
    );
    // Read as the person could not trick SYSTEM into: from the root of the
    // drive, never through a link, a junction or a mount point, and only a
    // plain file with one name.
    let bytes = boundary_session::owned::read_strictly(from, LARGEST).with_context(|| {
        format!(
            "The service did not take {}: it reads only a plain file, never through a link",
            from.display()
        )
    })?;
    let target = crate::login::installed_path()?;
    // Checked where only SYSTEM and administrators can read, so no copy of
    // anything is ever readable by a person before it passes.
    let folder = target.with_file_name("update");
    admin_only_folder(&folder)?;
    let staged = folder.join(format!("DeskVNC Support.{}.exe", std::process::id()));
    let result = std::fs::write(&staged, &bytes)
        .context("Cannot copy the new program for the service")
        .and_then(|()| check(&staged))
        .and_then(|version| {
            // Written again beside the service, where it takes the folder's
            // permissions, so people can read and run it as before. The same
            // bytes that passed: nobody else can change them in between.
            let beside =
                target.with_file_name(format!("DeskVNC Support.update-{}.exe", std::process::id()));
            let _ = std::fs::remove_file(&beside);
            std::fs::write(&beside, &bytes)
                .context("Cannot put the new program beside the service")?;
            crate::login::replace_installed(&beside).inspect_err(|_| {
                let _ = std::fs::remove_file(&beside);
            })?;
            Ok(version)
        });
    let _ = std::fs::remove_file(&staged);
    result
}

/// The version of `staged` when it may replace this service: signed, by
/// whoever signed this service, and newer.
#[cfg(windows)]
pub fn check(staged: &Path) -> Result<String> {
    check_against(&std::env::current_exe()?, staged)
}

/// [`check`] for the service program `own`.
#[cfg(windows)]
fn check_against(own: &Path, staged: &Path) -> Result<String> {
    use boundary_platform::secure::signer_of;
    let own = signer_of(own).context("This service is not signed, so it does not update itself")?;
    let theirs = signer_of(staged).context(
        "The new DeskVNC Support has no signature Windows trusts, so the service refused it",
    )?;
    anyhow::ensure!(
        own == theirs,
        "The new DeskVNC Support is signed by another publisher than the service, so the service refused it"
    );
    let version = instance::support_version(staged)
        .context("The new DeskVNC Support does not say which version it is")?;
    anyhow::ensure!(
        compare(Some(&version)).is_gt(),
        "The new DeskVNC Support is version {version}, not newer than the service's {VERSION}, so the service refused it"
    );
    Ok(version)
}

/// Restart the service from a process of its own, which outlives it.
#[cfg(windows)]
pub fn spawn_restart() -> Result<()> {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    const NEW_GROUP: u32 = 0x0000_0200;
    const BREAKAWAY: u32 = 0x0100_0000;
    let exe = crate::login::installed_path()?;
    let start = |flags| {
        let mut command = std::process::Command::new(&exe);
        command.arg("--restart-service").creation_flags(flags);
        sync::detached(&mut command).spawn()
    };
    start(NO_WINDOW | NEW_GROUP | BREAKAWAY)
        .or_else(|_| start(NO_WINDOW | NEW_GROUP))
        .map(|_| ())
        .context("Cannot start the restart")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_older_copy_is_replaced() {
        assert!(compare(None).is_lt());
        assert!(compare(Some("0.0.1")).is_lt());
        assert!(compare(Some(VERSION)).is_eq());
        assert!(compare(Some("999.0.0")).is_gt());
    }

    /// The service's rule, with Windows' own signed programs standing in:
    /// no signature, or another publisher's, is refused, and a program
    /// signed by the same publisher still has to be a newer DeskVNC Support.
    #[cfg(windows)]
    #[test]
    fn the_service_takes_only_a_newer_copy_from_its_own_publisher() {
        let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let microsoft: Vec<PathBuf> = [
            "explorer.exe",
            r"System32\notepad.exe",
            r"System32\ntoskrnl.exe",
        ]
        .iter()
        .map(|p| Path::new(&windows).join(p))
        .filter(|p| boundary_platform::secure::signer_of(p).is_some())
        .collect();
        let unsigned = std::env::current_exe().unwrap();
        // A service that is not signed takes nothing.
        let error = check_against(&unsigned, &unsigned).unwrap_err().to_string();
        assert!(error.contains("not signed"), "{error}");
        let Some(own) = microsoft.first() else {
            eprintln!("no program signed in its file here; skipping the rest");
            return;
        };
        // An unsigned candidate is refused.
        let error = check_against(own, &unsigned).unwrap_err().to_string();
        assert!(error.contains("no signature"), "{error}");
        // A released DeskVNC Support, signed by its publisher, when one is
        // given: itself is the same publisher but not newer, and Windows'
        // own programs are another publisher.
        if let Some(released) = std::env::var_os("DESKVNC_SIGNED_SUPPORT") {
            let released = PathBuf::from(released);
            assert!(boundary_platform::secure::signer_of(&released).is_some());
            let error = check_against(&released, &released).unwrap_err().to_string();
            assert!(error.contains("not newer"), "{error}");
            let error = check_against(&released, own).unwrap_err().to_string();
            assert!(error.contains("another publisher"), "{error}");
            eprintln!("checked against {}", released.display());
        }
        // The same publisher, but not DeskVNC Support: no version.
        if let Some(other) = microsoft.get(1) {
            let error = check_against(own, other).unwrap_err().to_string();
            assert!(
                error.contains("does not say which version") || error.contains("another publisher"),
                "{error}"
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_copy_is_replaced_whole() {
        let dir = tempfile::tempdir().unwrap();
        let me = dir.path().join("new");
        std::fs::write(&me, b"new program").unwrap();
        let target = dir.path().join(if cfg!(windows) {
            "DeskVNC Support.exe"
        } else {
            "deskvnc-support"
        });
        std::fs::write(&target, b"old").unwrap();
        replace(&me, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new program");
        // Nothing left beside it.
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");
    }
}
