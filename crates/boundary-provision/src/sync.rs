//! Keeping DeskVNC Support at the version that came with DeskVNC.
//!
//! Every DeskVNC package carries the matching DeskVNC Support. When DeskVNC
//! starts it runs that copy with `--update-installed`, which brings every
//! installed copy of Support up to its own version: the person's own copies
//! directly, and on Windows the service's copy under Program Files by asking
//! the service, which runs as SYSTEM, to replace itself. Nothing is fetched
//! from the internet: the newer program is the one inside DeskVNC.
//!
//! The service is asked through a small file in the data folder of the
//! person who set it up, the one it already reads ([`REQUEST`]). It answers
//! with a line in [`ANSWERS`]. It takes the candidate only when Windows
//! trusts its signature, the signer is the one that signed the service
//! itself, and it is a strictly newer version, so a person can never use it
//! to run a program of their own as SYSTEM, nor to go back a version.
//!
//! What the last run did is kept in [`RECORD`], so DeskVNC's Get help and
//! Support's own Permissions page can both say "updated with DeskVNC", or
//! why not and what to do about it.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Carried by a DeskVNC Support whose service updates itself when asked.
/// Copies from before carry nothing, and are updated with an administrator
/// once instead.
pub const SELF_UPDATE_MARK: &[u8] = b"DESKVNC_SUPPORT_SELF_UPDATE=1;";

/// Whether the program at `exe` is a DeskVNC Support that updates itself.
pub fn knows_self_update(exe: &Path) -> bool {
    std::fs::read(exe).is_ok_and(|bytes| has_mark(&bytes))
}

fn has_mark(bytes: &[u8]) -> bool {
    bytes
        .windows(SELF_UPDATE_MARK.len())
        .any(|w| w == SELF_UPDATE_MARK)
}

/// The request for the service, in the person's data folder.
pub const REQUEST: &str = "support-update-request.json";
/// The service's answers, one JSON line each, in the same folder.
pub const ANSWERS: &str = "support-update.log";
/// What the last `--update-installed` did.
pub const RECORD: &str = "support-sync.json";

/// What DeskVNC asks of the service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Matched by the answer.
    pub id: String,
    /// The newer program, as DeskVNC carries it.
    pub from: PathBuf,
    /// When it was asked, in seconds since 1970. A service that started
    /// later, as the updated one does, leaves it to the one it replaced.
    #[serde(default)]
    pub at: u64,
}

/// What the service answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub id: String,
    pub ok: bool,
    pub message: String,
}

/// The answer to request `id` in `log`, the newest first.
pub fn answer_in(log: &str, id: &str) -> Option<Answer> {
    log.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Answer>(line.trim()).ok())
        .find(|a| a.id == id)
}

/// What happened to one installed copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// Brought up to DeskVNC's version.
    Updated,
    /// At DeskVNC's version already.
    Current,
    /// Newer than DeskVNC's, which is never gone back from.
    Newer,
    /// Needs an administrator once: the person's account cannot change it.
    NeedsAdmin,
    /// Tried, and it did not work.
    Failed,
}

/// One installed copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Copy {
    pub path: PathBuf,
    /// "service", "own", "applications", "login window"…
    pub role: String,
    /// Its version before, when it says.
    pub before: Option<String>,
    pub state: State,
    pub message: Option<String>,
}

/// What `--update-installed` did, as it prints it and keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// The version that came with DeskVNC.
    pub version: String,
    /// The copy that did it: the one inside DeskVNC.
    pub from: PathBuf,
    /// Seconds since 1970.
    pub at: u64,
    pub copies: Vec<Copy>,
}

impl Report {
    /// Some copy still needs an administrator.
    pub fn needs_admin(&self) -> bool {
        self.copies.iter().any(|c| c.state == State::NeedsAdmin)
    }
    /// Some copy could not be updated for another reason.
    pub fn failed(&self) -> bool {
        self.copies.iter().any(|c| c.state == State::Failed)
    }
    /// One line for a person: what was done, or what is left.
    pub fn summary(&self) -> String {
        let v = &self.version;
        if let Some(c) = self.copies.iter().find(|c| c.state == State::Failed) {
            return format!(
                "DeskVNC Support {v} came with DeskVNC, but the copy at {} could not be updated: {}",
                c.path.display(),
                c.message.as_deref().unwrap_or("no reason given")
            );
        }
        if let Some(c) = self.copies.iter().find(|c| c.state == State::NeedsAdmin) {
            return c.message.clone().unwrap_or_else(|| {
                format!(
                    "DeskVNC Support {v} came with DeskVNC. Updating the {} copy needs an administrator once",
                    c.role
                )
            });
        }
        if self.copies.iter().any(|c| c.state == State::Updated) {
            format!("DeskVNC Support {v}, updated with DeskVNC")
        } else if self.copies.is_empty() {
            format!("DeskVNC Support {v} comes with DeskVNC")
        } else {
            format!("DeskVNC Support {v}, up to date with DeskVNC")
        }
    }
}

/// Keep `report` for Get help and Support's Permissions page.
pub fn record(dir: &Path, report: &Report) -> std::io::Result<()> {
    let body = serde_json::to_vec_pretty(report).map_err(std::io::Error::other)?;
    let partial = dir.join(format!("{RECORD}.{}.partial", std::process::id()));
    std::fs::write(&partial, body)?;
    std::fs::rename(&partial, dir.join(RECORD))
}

/// What the last run did, if one ran.
pub fn recorded(dir: &Path) -> Option<Report> {
    serde_json::from_slice(&std::fs::read(dir.join(RECORD)).ok()?).ok()
}

/// Seconds since 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// Where a package of DeskVNC carries DeskVNC Support, for the DeskVNC
/// program at `viewer`: beside it on Windows, in the app bundle's Library
/// on macOS, and in the package's lib folder on Linux (the deb's
/// /usr/lib/DeskVNCViewer, or the same inside an AppImage).
pub fn bundled_in(viewer: &Path) -> Vec<PathBuf> {
    let Some(dir) = viewer.parent() else {
        return Vec::new();
    };
    if cfg!(windows) {
        vec![dir.join("DeskVNC Support.exe")]
    } else if cfg!(target_os = "macos") {
        // Contents/MacOS/deskvncviewer -> Contents/Library/...
        dir.parent()
            .map(|contents| contents.join("Library/DeskVNC Support.app/Contents/MacOS/boundary"))
            .into_iter()
            .collect()
    } else {
        // Named after the product or after the program, by bundler version.
        let mut found: Vec<PathBuf> = dir
            .parent()
            .map(|usr| {
                ["DeskVNCViewer", "deskvncviewer"]
                    .map(|name| usr.join("lib").join(name).join("deskvnc-support"))
            })
            .into_iter()
            .flatten()
            .collect();
        found.push(dir.join("deskvnc-support"));
        found
    }
}

/// The DeskVNC Support this DeskVNC carries, if it carries one.
pub fn bundled_support() -> Option<PathBuf> {
    let viewer = std::env::current_exe().ok()?;
    bundled_in(&viewer).into_iter().find(|p| p.is_file())
}

/// Whether `path` is inside a DeskVNC package rather than a copy of
/// DeskVNC Support installed on its own.
pub fn is_bundled(path: &Path) -> bool {
    let s = path.to_string_lossy().to_lowercase().replace('\\', "/");
    s.contains("deskvncviewer.app/contents/library/")
        || s.contains("/lib/deskvncviewer/")
        || s.contains("/deskvncviewer/deskvnc support.exe")
}

/// Variables an AppImage sets for the program inside it. A DeskVNC Support
/// started from DeskVNC's AppImage would take DeskVNC's image for its own
/// (`--install` copies `$APPIMAGE`), so they are never passed on.
const APPIMAGE_VARS: &[&str] = &["APPIMAGE", "APPDIR", "ARGV0", "OWD", "APPIMAGE_UUID"];

/// A command that runs DeskVNC Support at `exe` with `args`, with no
/// console window on Windows and none of an AppImage's variables.
pub fn command(exe: &Path, args: &[&str]) -> std::process::Command {
    let mut command = std::process::Command::new(exe);
    command.args(args);
    for var in APPIMAGE_VARS {
        command.env_remove(var);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

/// Start DeskVNC Support at `exe` as an app of its own, with `args`, and do
/// not wait. On macOS through Launch Services, so the app is its own
/// responsible process and macOS asks about and remembers the screen and
/// input permissions for DeskVNC Support, not for whoever started it.
/// `quiet` keeps it from coming forward there.
pub fn launch(exe: &Path, args: &[&str], quiet: bool) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    if let Some(bundle) = exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
    {
        let mut open = std::process::Command::new("/usr/bin/open");
        open.arg("-n");
        if quiet {
            open.arg("-g");
        }
        open.arg(bundle);
        if !args.is_empty() {
            open.arg("--args").args(args);
        }
        return detached(&mut open).spawn().map(|_| ());
    }
    let _ = quiet;
    let mut command = std::process::Command::new(exe);
    command.args(args);
    for var in APPIMAGE_VARS {
        command.env_remove(var);
    }
    detached(&mut command).spawn().map(|_| ())
}

/// `command` with none of this process's input and output. An app started
/// from `--update-installed` runs on long after it; holding the pipes
/// DeskVNC reads that run's answer from, it kept DeskVNC waiting for as long
/// as the app ran.
pub fn detached(command: &mut std::process::Command) -> &mut std::process::Command {
    use std::process::Stdio;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_is_found_in_a_program() {
        let mut bytes = b"MZ junk".to_vec();
        assert!(!has_mark(&bytes));
        bytes.extend_from_slice(SELF_UPDATE_MARK);
        bytes.extend_from_slice(b" tail");
        assert!(has_mark(&bytes));
    }

    #[test]
    fn the_answer_to_a_request_is_found_by_its_id() {
        let log = "{\"id\":\"a\",\"ok\":false,\"message\":\"no\"}\nnot json\n{\"id\":\"b\",\"ok\":true,\"message\":\"yes\"}\n";
        assert!(answer_in(log, "b").unwrap().ok);
        assert!(!answer_in(log, "a").unwrap().ok);
        assert_eq!(answer_in(log, "c"), None);
    }

    #[test]
    fn the_bundled_copy_is_looked_for_where_packages_put_it() {
        if cfg!(windows) {
            assert_eq!(
                bundled_in(Path::new(
                    r"C:\Program Files\DeskVNCViewer\deskvncviewer.exe"
                )),
                vec![PathBuf::from(
                    r"C:\Program Files\DeskVNCViewer\DeskVNC Support.exe"
                )]
            );
        } else if cfg!(target_os = "macos") {
            assert_eq!(
                bundled_in(Path::new(
                    "/Applications/DeskVNCViewer.app/Contents/MacOS/deskvncviewer"
                ))[0],
                PathBuf::from(
                    "/Applications/DeskVNCViewer.app/Contents/Library/DeskVNC Support.app/Contents/MacOS/boundary"
                )
            );
        } else {
            assert_eq!(
                bundled_in(Path::new("/usr/bin/deskvncviewer"))[0],
                PathBuf::from("/usr/lib/DeskVNCViewer/deskvnc-support")
            );
        }
        assert!(is_bundled(Path::new(
            r"C:\Users\someone\AppData\Local\DeskVNCViewer\DeskVNC Support.exe"
        )));
        assert!(is_bundled(Path::new(
            "/Applications/DeskVNCViewer.app/Contents/Library/DeskVNC Support.app/Contents/MacOS/boundary"
        )));
        assert!(is_bundled(Path::new(
            "/usr/lib/DeskVNCViewer/deskvnc-support"
        )));
        assert!(!is_bundled(Path::new(
            r"C:\Program Files\DeskVNC Support\DeskVNC Support.exe"
        )));
    }

    #[test]
    fn the_summary_says_what_is_left() {
        let copy = |state| Copy {
            path: "/x".into(),
            role: "service".into(),
            before: Some("0.37.3".into()),
            state,
            message: None,
        };
        let mut report = Report {
            version: "0.38.0".into(),
            from: "/b".into(),
            at: 0,
            copies: vec![copy(State::Updated)],
        };
        assert_eq!(
            report.summary(),
            "DeskVNC Support 0.38.0, updated with DeskVNC"
        );
        report.copies.push(copy(State::NeedsAdmin));
        assert!(report.needs_admin());
        assert!(report.summary().contains("administrator"));
    }
}
