//! One DeskVNC per person, and the newest one.
//!
//! `tauri-plugin-single-instance` already sends a second launch to the
//! running window and ends it. That alone would keep an old copy running
//! when a newer one is opened, so before the plugin starts this asks an
//! older running copy to quit (ending it after a few seconds if it does
//! not), and the newer one carries on. Same version or older: the plugin
//! brings the running window forward as before. The rule and the files are
//! DeskVNC Support's (`boundary_provision::instance`), under its own name.

use boundary_provision::instance::{self, Copy, Decision, Request};
use std::path::Path;
use std::time::Duration;

const APP: &str = "viewer";
/// Flags of runs that are not the app: the Windows keyboard helper.
const ROLES: &[&str] = &["--dvv-keyboard-helper"];

fn me() -> Copy {
    Copy::this(env!("CARGO_PKG_VERSION"))
}

/// Whether `exe` is a copy of DeskVNC, by its program's name.
fn is_viewer(exe: &Path) -> bool {
    let path = exe.to_string_lossy();
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let stem = name.strip_suffix(".exe").unwrap_or(name);
    stem.eq_ignore_ascii_case("deskvncviewer")
}

/// Before the single instance plugin: end an older copy that runs, so this
/// one takes over instead of handing itself to it.
pub fn replace_older() {
    let Ok(dir) = boundary_provision::platform::data_dir() else {
        return;
    };
    let me = me();
    let running = instance::announced(&dir, APP).filter(|c| c.pid != me.pid && instance::alive(c));
    let pids: Vec<u32> = match running {
        Some(them) => match instance::decide(&me, &them, &me.exe) {
            Decision::Replace => {
                let _ = instance::send(&dir, APP, Request::Quit);
                vec![them.pid]
            }
            Decision::Defer => return,
        },
        // A copy from before this change says nothing; any that has run a
        // while is older than this one. A copy started together with this
        // one is left to the plugin.
        None => instance::legacy(is_viewer, ROLES)
            .into_iter()
            .filter(|found| found.age >= 10)
            .map(|found| found.pid)
            .collect(),
    };
    if pids.is_empty() {
        return;
    }
    let all_gone = || pids.iter().all(|pid| instance::gone(*pid));
    if !instance::wait_for(Duration::from_secs(6), all_gone) {
        for pid in &pids {
            instance::kill(*pid);
        }
        instance::wait_for(Duration::from_secs(3), all_gone);
    }
}

/// Once the window exists: say this copy runs, and quit or come forward
/// when a later copy asks.
pub fn hold(app: &tauri::AppHandle) {
    let Ok(dir) = boundary_provision::platform::data_dir() else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let _ = instance::announce(&dir, APP, &me());
    let app = app.clone();
    instance::watch(dir, APP, move |request| match request {
        Request::Quit => app.exit(0),
        Request::Show | Request::Permissions => {
            use tauri::Manager;
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }
    });
}

/// Take this copy's word back as it quits.
pub fn withdraw() {
    if let Ok(dir) = boundary_provision::platform::data_dir() {
        instance::withdraw(&dir, APP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_of_deskvnc_are_known_by_name_and_support_is_not() {
        assert!(is_viewer(Path::new(
            r"C:\Program Files\DeskVNCViewer\deskvncviewer.exe"
        )));
        assert!(is_viewer(Path::new("/usr/bin/deskvncviewer")));
        assert!(!is_viewer(Path::new(
            r"C:\Program Files\DeskVNC Support\DeskVNC Support.exe"
        )));
    }
}
