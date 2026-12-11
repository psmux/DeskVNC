//! Starting an app in the background when the person signs in, so unattended
//! access is ready without anyone opening it.
//!
//! Each app names its own entry, so DeskVNC and DeskVNC Support are set
//! independently. The entry starts the app with [`BACKGROUND`].
//!
//! An entry records one program's path. Which copy that should be is the
//! app's choice (see [`choose`]): the copy it installs, when there is one,
//! rather than whatever copy happened to be running when the box was ticked.
//! A field report had the entry still naming a 0.36 copy in Downloads after
//! the service had installed 0.37 under Program Files, so every sign in
//! started the old copy. [`state`] tells such an entry from a current one and
//! [`repair`] points it at the right copy again.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// One app's sign in entry.
#[derive(Clone, Copy)]
pub struct Entry {
    /// The entry's name on Windows and Linux.
    pub name: &'static str,
    /// The launch agent's label on macOS.
    pub label: &'static str,
    /// The Linux autostart file's name, without `.desktop`.
    pub file: &'static str,
}

/// The flag an entry starts the app with.
pub const BACKGROUND: &str = "--background";

/// What an entry is like now, against the program it should start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// There is no entry.
    Off,
    /// The entry starts the program it should.
    Current,
    /// The entry starts another program, one that is gone, or one this could
    /// not read back (`None`). Switched on, but in need of [`repair`].
    Stale(Option<PathBuf>),
}

impl State {
    /// Whether there is an entry at all, current or not.
    pub fn on(&self) -> bool {
        !matches!(self, State::Off)
    }
}

/// The copy an entry should start: the first of `preferred` that `exists`,
/// in order, else `current`, the copy running now.
pub fn choose(preferred: &[PathBuf], current: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
    preferred
        .iter()
        .find(|p| exists(p))
        .cloned()
        .unwrap_or_else(|| current.to_path_buf())
}

/// Whether two program paths name the same file. Windows paths ignore case.
pub fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if cfg!(windows) {
        let lower = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
        if lower(a) == lower(b) {
            return true;
        }
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// [`State`] from what the entry records (`None` for no entry, `Some(None)`
/// for one this could not read), given the program it should start.
pub fn judge(
    recorded: Option<Option<PathBuf>>,
    wanted: &Path,
    exists: impl Fn(&Path) -> bool,
    same: impl Fn(&Path, &Path) -> bool,
) -> State {
    match recorded {
        None => State::Off,
        Some(Some(program)) if exists(&program) && same(&program, wanted) => State::Current,
        Some(program) => State::Stale(program),
    }
}

/// What the entry is like now against `wanted`.
pub fn state(entry: Entry, wanted: &Path) -> State {
    judge(recorded(entry), wanted, Path::exists, same_path)
}

/// Point a switched on entry at `wanted` when it starts anything else.
/// `Ok(true)` when it was rewritten. An entry that is off stays off.
pub fn repair(entry: Entry, wanted: &Path) -> Result<bool> {
    match state(entry, wanted) {
        State::Off | State::Current => Ok(false),
        State::Stale(_) => set_to(entry, true, wanted).map(|()| true),
    }
}

/// Switch the entry on for the copy running now, or off.
pub fn set(entry: Entry, on: bool) -> Result<()> {
    set_to(entry, on, &exe()?)
}

/// Whether the entry exists, whatever it starts.
pub fn enabled(entry: Entry) -> bool {
    recorded(entry).is_some()
}

/// The program a command line starts: the quoted first word, or, unquoted,
/// everything before the first ` --` (a path can hold spaces) or the whole.
pub fn program_of(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let program = if let Some(rest) = command.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        command.split(" --").next()?.trim()
    };
    (!program.is_empty()).then(|| PathBuf::from(program))
}

fn exe() -> Result<PathBuf> {
    std::env::current_exe().context("This app cannot find itself")
}

#[cfg(windows)]
const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(windows)]
fn reg(args: &[&str]) -> Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    // No console flashing up behind a windowed app.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Ok(std::process::Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()?)
}

/// The value's data from what `reg query` prints:
/// `    <name>    REG_SZ    <data>`.
pub fn reg_value(output: &str, name: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let line = line.trim_start();
        let rest = line.strip_prefix(name)?;
        // "DeskVNC" must not read the line of "DeskVNC Support".
        let rest = rest.strip_prefix("    ")?;
        let (_, data) = rest.split_once("REG_SZ")?;
        Some(data.trim().to_owned())
    })
}

/// What the entry records: `None` for no entry, `Some(None)` for one whose
/// program could not be read.
#[cfg(windows)]
fn recorded(entry: Entry) -> Option<Option<PathBuf>> {
    let output = reg(&["query", RUN, "/v", entry.name]).ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        reg_value(&String::from_utf8_lossy(&output.stdout), entry.name)
            .and_then(|data| program_of(&data)),
    )
}
#[cfg(windows)]
pub fn set_to(entry: Entry, on: bool, exe: &Path) -> Result<()> {
    let status = if on {
        let value = format!("\"{}\" {BACKGROUND}", exe.display());
        reg(&[
            "add", RUN, "/v", entry.name, "/t", "REG_SZ", "/d", &value, "/f",
        ])?
        .status
    } else {
        reg(&["delete", RUN, "/v", entry.name, "/f"])?.status
    };
    anyhow::ensure!(
        status.success(),
        "Windows did not accept the sign in setting"
    );
    Ok(())
}

/// The launch agent for `label` that starts `exe`.
pub fn launch_agent(label: &str, exe: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{}</string>
<key>ProgramArguments</key><array><string>{}</string><string>{BACKGROUND}</string></array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
<key>LimitLoadToSessionType</key><string>Aqua</string>
</dict></plist>
"#,
        xml_escape(label),
        xml_escape(&exe.to_string_lossy())
    )
}
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
/// The program a launch agent starts: the first string of its
/// `ProgramArguments`.
pub fn launch_agent_program(plist: &str) -> Option<PathBuf> {
    let (_, after) = plist.split_once("<key>ProgramArguments</key>")?;
    let (_, after) = after.split_once("<string>")?;
    let (program, _) = after.split_once("</string>")?;
    let program = program
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    (!program.trim().is_empty()).then(|| PathBuf::from(program.trim()))
}

#[cfg(target_os = "macos")]
fn plist(entry: Entry) -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("HOME").context("No home folder")?)
            .join(format!("Library/LaunchAgents/{}.plist", entry.label)),
    )
}
#[cfg(target_os = "macos")]
fn recorded(entry: Entry) -> Option<Option<PathBuf>> {
    let path = plist(entry).ok()?;
    path.exists().then(|| {
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|body| launch_agent_program(&body))
    })
}
#[cfg(target_os = "macos")]
pub fn set_to(entry: Entry, on: bool, exe: &Path) -> Result<()> {
    let path = plist(entry)?;
    if !on {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().context("No LaunchAgents folder")?)?;
    std::fs::write(&path, launch_agent(entry.label, exe))?;
    Ok(())
}

/// The autostart file that starts `exe`.
pub fn desktop_entry(name: &str, exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec=\"{}\" {BACKGROUND}\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n",
        exe.display()
    )
}
/// The program an autostart file starts, from its `Exec` line.
pub fn desktop_entry_program(body: &str) -> Option<PathBuf> {
    body.lines()
        .find_map(|line| line.trim().strip_prefix("Exec="))
        .and_then(program_of)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_file(entry: Entry) -> Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("No configuration folder")?;
    Ok(config.join(format!("autostart/{}.desktop", entry.file)))
}
#[cfg(all(unix, not(target_os = "macos")))]
fn recorded(entry: Entry) -> Option<Option<PathBuf>> {
    let path = desktop_file(entry).ok()?;
    path.exists().then(|| {
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|body| desktop_entry_program(&body))
    })
}
#[cfg(all(unix, not(target_os = "macos")))]
pub fn set_to(entry: Entry, on: bool, exe: &Path) -> Result<()> {
    let path = desktop_file(entry)?;
    if !on {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    // An AppImage runs from a mount that goes when it quits; start the
    // AppImage file itself.
    let exe = match std::env::var_os("APPIMAGE") {
        Some(image) if is_running_copy(exe) => PathBuf::from(image),
        _ => exe.to_path_buf(),
    };
    std::fs::create_dir_all(path.parent().context("No autostart folder")?)?;
    std::fs::write(&path, desktop_entry(entry.name, &exe))?;
    Ok(())
}
#[cfg(all(unix, not(target_os = "macos")))]
fn is_running_copy(exe: &Path) -> bool {
    std::env::current_exe().is_ok_and(|current| current == exe)
}

#[cfg(not(any(windows, unix)))]
fn recorded(_: Entry) -> Option<Option<PathBuf>> {
    None
}
#[cfg(not(any(windows, unix)))]
pub fn set_to(_: Entry, _: bool, _: &Path) -> Result<()> {
    anyhow::bail!("This system has no sign in entries")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn the_installed_copy_wins_over_the_running_one() {
        let installed = p(r"C:\Program Files\DeskVNC Support\DeskVNC Support.exe");
        let own = p(r"C:\Users\someone\AppData\Local\Programs\DeskVNC Support\DeskVNC Support.exe");
        let running =
            p(r"C:\Users\someone\Downloads\DeskVNC-Support-Windows (1)\DeskVNC Support.exe");
        let both = [installed.clone(), own.clone()];
        assert_eq!(choose(&both, &running, |_| true), installed);
        // No service copy: the person's own installed copy.
        assert_eq!(choose(&both, &running, |q| q == own), own);
        // Neither: the copy running now, wherever it is.
        assert_eq!(choose(&both, &running, |_| false), running);
        assert_eq!(choose(&[], &running, |_| true), running);
    }

    #[test]
    fn an_entry_for_another_or_a_missing_copy_needs_repair() {
        let wanted = p("/Applications/DeskVNC Support.app/Contents/MacOS/boundary");
        let old = p("/Users/someone/Downloads/DeskVNC Support.app/Contents/MacOS/boundary");
        let eq = |a: &Path, b: &Path| a == b;
        assert_eq!(judge(None, &wanted, |_| true, eq), State::Off);
        assert_eq!(
            judge(Some(Some(wanted.clone())), &wanted, |_| true, eq),
            State::Current
        );
        assert_eq!(
            judge(Some(Some(old.clone())), &wanted, |_| true, eq),
            State::Stale(Some(old))
        );
        // The right path, but the file is gone.
        assert_eq!(
            judge(Some(Some(wanted.clone())), &wanted, |_| false, eq),
            State::Stale(Some(wanted.clone()))
        );
        assert_eq!(judge(Some(None), &wanted, |_| true, eq), State::Stale(None));
        assert!(State::Stale(None).on() && State::Current.on() && !State::Off.on());
    }

    #[test]
    fn the_program_is_read_back_from_each_kind_of_entry() {
        let downloads =
            r"C:\Users\someone\Downloads\DeskVNC-Support-Windows (1)\DeskVNC Support.exe";
        let query = format!(
            "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    DeskVNC Support    REG_SZ    \"{downloads}\" --background\r\n\r\n"
        );
        let data = reg_value(&query, "DeskVNC Support").unwrap();
        assert_eq!(program_of(&data), Some(p(downloads)));
        assert_eq!(reg_value(&query, "DeskVNC"), None);
        // Written by hand, unquoted, with spaces in the path.
        assert_eq!(
            program_of(r"C:\Program Files\DeskVNC Support\DeskVNC Support.exe --background"),
            Some(p(r"C:\Program Files\DeskVNC Support\DeskVNC Support.exe"))
        );
        assert_eq!(program_of("  "), None);

        let exe = p("/Users/someone/Apps & Tools/DeskVNC Support.app/Contents/MacOS/boundary");
        let agent = launch_agent("com.psmux.deskvnc.support", &exe);
        assert!(agent.contains("Apps &amp; Tools"));
        assert_eq!(launch_agent_program(&agent), Some(exe));

        let linux = p("/home/someone/.local/share/deskvnc-support/deskvnc-support");
        let desktop = desktop_entry("DeskVNC Support", &linux);
        assert_eq!(desktop_entry_program(&desktop), Some(linux));
    }

    #[test]
    fn windows_paths_match_whatever_their_case() {
        let a = p(r"C:\Program Files\DeskVNC Support\DeskVNC Support.exe");
        let b = p(r"c:\program files\deskvnc support\deskvnc support.exe");
        assert_eq!(same_path(&a, &b), cfg!(windows));
        assert!(same_path(&a, &a));
    }
}
