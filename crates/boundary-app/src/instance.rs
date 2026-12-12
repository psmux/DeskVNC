//! Exactly one copy of the app in the tray per person.
//!
//! Only the interactive app takes part. The service, the copy it starts at
//! the sign in screen, the SYSTEM copy that shows the secure desktop and
//! every one shot step (setup, installing the service) return from
//! `other_mode` in main.rs before this is reached, and are left alone when
//! looking for other copies, by their command line.
//!
//! See `boundary_provision::instance` for the rule: a newer version, or at
//! the same version the installed copy, takes over; anything else brings
//! the running copy forward and exits.

use boundary_provision::instance::{self, Copy, Decision, Request};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The name the files beside the lock carry.
const APP: &str = "support";
/// The command line flags of the roles that run beside the app on purpose.
pub const ROLES: &[&str] = &[
    "--service",
    "--login-screen",
    "--secure-desktop",
    "--setup",
    "--install-service",
    "--uninstall-service",
    "--install",
    "--install-login-screen",
    "--uninstall-login-screen",
    "--login-screen-status",
    "--status-json",
    "--set-up",
    "--update-installed",
    "--restart-service",
];
/// How long a copy asked to quit gets before it is ended.
const QUIT_GRACE: Duration = Duration::from_secs(6);
/// A copy from before this existed, running longer than this, is no copy
/// that is still deciding whether to run.
const SETTLED: u64 = 15;

/// Set when another copy asked this one to come forward.
pub static SHOW: AtomicBool = AtomicBool::new(false);
/// Set when that copy asked for the Permissions page.
pub static PERMISSIONS: AtomicBool = AtomicBool::new(false);

/// What `main` does next.
pub enum Start {
    /// Run, holding the lock (or without one, as before, when the data
    /// folder cannot be used at all).
    Run(Option<std::fs::File>),
    /// Another copy runs and stays: exit.
    Exit,
}

fn me() -> Copy {
    Copy::this(env!("CARGO_PKG_VERSION"))
}

/// Become the one running copy, or step aside for the right one.
pub fn start(background: bool, permissions: bool) -> Start {
    let Ok(dir) = boundary_provision::platform::data_dir() else {
        return Start::Run(crate::only_instance());
    };
    let me = me();
    if let Some(lock) = crate::only_instance() {
        return Start::Run(Some(hold(&dir, &me, lock)));
    }
    // Two copies started together, as at sign in by the service and by the
    // sign in entry, may find the lock taken before the holder said who it
    // is. It says so at once, so a moment is enough.
    let mut running = live_announcement(&dir, &me);
    if running.is_none() {
        std::thread::sleep(Duration::from_millis(1500));
        if let Some(lock) = crate::only_instance() {
            return Start::Run(Some(hold(&dir, &me, lock)));
        }
        running = live_announcement(&dir, &me);
    }
    let preferred = crate::unattended::autostart::preferred();
    match running {
        Some(them) => match instance::decide(&me, &them, &preferred) {
            Decision::Replace => {
                note(
                    &dir,
                    &format!(
                        "version {} at {} takes over from version {} at {}",
                        me.version,
                        me.exe.display(),
                        them.version,
                        them.exe.display()
                    ),
                );
                take_over(&dir, &me, &[them.pid], background)
            }
            Decision::Defer => {
                if permissions {
                    let _ = instance::send(&dir, APP, Request::Permissions);
                } else if !background {
                    let _ = instance::send(&dir, APP, Request::Show);
                }
                Start::Exit
            }
        },
        None => {
            // Nobody said who holds it: a copy from before this existed, or
            // one quitting, which takes its word back first.
            let old: Vec<u32> = instance::legacy(is_support, ROLES)
                .into_iter()
                .map(|found| found.pid)
                .collect();
            if old.is_empty() {
                // Quitting: wait for it, as before.
                let mut lock = None;
                let most = Duration::from_secs(if background { 30 } else { 10 });
                instance::wait_for(most, || {
                    lock = crate::only_instance();
                    lock.is_some()
                });
                match lock {
                    Some(lock) => Start::Run(Some(hold(&dir, &me, lock))),
                    None => Start::Exit,
                }
            } else {
                note(
                    &dir,
                    &format!(
                        "version {} at {} takes over from an older copy ({} running)",
                        me.version,
                        me.exe.display(),
                        old.len()
                    ),
                );
                take_over(&dir, &me, &old, background)
            }
        }
    }
}

/// The copy that said it runs, if it still does and is not this one.
fn live_announcement(dir: &Path, me: &Copy) -> Option<Copy> {
    instance::announced(dir, APP).filter(|c| c.pid != me.pid && instance::alive(c))
}

/// Ask `pids` to quit, end them if they do not, and run once the lock is
/// free.
fn take_over(dir: &Path, me: &Copy, pids: &[u32], background: bool) -> Start {
    let _ = instance::send(dir, APP, Request::Quit);
    let mut lock = None;
    let mut acquire = || {
        lock = crate::only_instance();
        lock.is_some()
    };
    if !instance::wait_for(QUIT_GRACE, &mut acquire) {
        for pid in pids {
            instance::kill(*pid);
        }
        instance::wait_for(Duration::from_secs(5), &mut acquire);
    }
    match lock {
        Some(lock) => Start::Run(Some(hold(dir, me, lock))),
        None => {
            // It could not be ended: one started as administrator cannot be
            // by a copy that is not. It goes on running; this one does not.
            note(
                dir,
                "the running copy did not quit and could not be ended; leaving it",
            );
            let _ = background;
            Start::Exit
        }
    }
}

/// Say this copy runs, and answer what later copies ask.
fn hold(dir: &Path, me: &Copy, lock: std::fs::File) -> std::fs::File {
    let _ = instance::announce(dir, APP, me);
    instance::watch(dir.to_path_buf(), APP, |request| {
        match request {
            Request::Show => SHOW.store(true, Ordering::Relaxed),
            Request::Permissions => {
                PERMISSIONS.store(true, Ordering::Relaxed);
                SHOW.store(true, Ordering::Relaxed);
            }

            Request::Quit => crate::TERMINATED.store(true, Ordering::Relaxed),
        }
        wake();
    });
    // Copies from before this existed know nothing of requests. One opened
    // while this runs is ended, and this one comes forward in its place, as
    // a newer copy would have made it.
    std::thread::spawn(|| {
        let mut seen = None;
        loop {
            std::thread::sleep(Duration::from_secs(4));
            if crate::TERMINATED.load(Ordering::Relaxed) {
                return;
            }
            let Ok(dir) = boundary_provision::platform::data_dir() else {
                continue;
            };
            // Settings DeskVNC's Get help changed are read in on the next
            // frame, even with the window hidden in the tray.
            let changed = std::fs::metadata(dir.join("access.json"))
                .and_then(|m| m.modified())
                .ok();
            if changed != seen {
                seen = changed;
                wake();
            }
            let announced = instance::announced(&dir, APP).map(|c| c.pid);
            for old in instance::legacy(is_support, ROLES) {
                if old.age >= SETTLED && Some(old.pid) != announced && instance::kill(old.pid) {
                    note(
                        &dir,
                        &format!("ended an older copy at {}", old.exe.display()),
                    );
                    SHOW.store(true, Ordering::Relaxed);
                    wake();
                }
            }
        }
    });
    lock
}

/// Take this copy's word back as it quits.
pub fn withdraw() {
    if let Ok(dir) = boundary_provision::platform::data_dir() {
        instance::withdraw(&dir, APP);
    }
}

/// The window's context, for waking it from another thread.
pub static CONTEXT: std::sync::OnceLock<eframe::egui::Context> = std::sync::OnceLock::new();
fn wake() {
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
}

fn note(dir: &Path, line: &str) {
    crate::journal::note(dir, "unattended.log", line);
}

/// Whether `exe` is a copy of DeskVNC Support, by the names releases give
/// it. A build from a checkout, named `boundary` outside a bundle, is not
/// counted, so nothing else of that name is ever ended.
pub fn is_support(exe: &Path) -> bool {
    let path = exe.to_string_lossy();
    // Either separator, so a Windows path reads the same everywhere.
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    matches!(
        name.as_str(),
        "deskvnc support.exe" | "deskvnc-support" | "deskvnc-support.appimage"
    ) || (name == "boundary" && path.contains("DeskVNC Support.app/Contents/MacOS/"))
        // A copy still running the program an update moved aside (Windows)
        // or renamed over (Linux).
        || (name.starts_with("deskvnc support.old-") && name.ends_with(".exe"))
        || name == "deskvnc-support (deleted)"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_known_by_the_names_releases_give_them() {
        assert!(is_support(Path::new(
            r"C:\Users\someone\Downloads\DeskVNC-Support-Windows (1)\DeskVNC Support.exe"
        )));
        assert!(is_support(Path::new(
            "/Applications/DeskVNC Support.app/Contents/MacOS/boundary"
        )));
        assert!(is_support(Path::new(
            "/home/someone/.local/share/deskvnc-support/deskvnc-support"
        )));
        assert!(!is_support(Path::new("/usr/local/bin/boundary")));
        // Still running after an update moved its program aside.
        assert!(is_support(Path::new(
            r"C:\Program Files\DeskVNC Support\DeskVNC Support.old-4896.exe"
        )));
        assert!(!is_support(Path::new(
            r"C:\Program Files\DeskVNCViewer\deskvncviewer.exe"
        )));
    }

    #[test]
    fn every_role_that_runs_beside_the_app_is_left_alone() {
        for flag in [
            "--service",
            "--login-screen",
            "--secure-desktop",
            "--setup",
            "--install-service",
        ] {
            assert!(ROLES.contains(&flag), "{flag}");
        }
        assert!(!ROLES.contains(&"--background"));
    }
}
