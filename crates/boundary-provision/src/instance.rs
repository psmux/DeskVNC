//! One running copy of an app per person.
//!
//! A person ends up with copies of an app in several places: the one the
//! service installed, their own installed copy, and downloads they opened
//! once. Two of them running at once answer as the same computer, fight
//! over the tray and confuse everyone. Each app holds a lock in its data
//! folder while it runs (the caller makes that) and writes which copy it is
//! beside it, with [`announce`]. A copy that starts while another holds the
//! lock reads that, and [`decide`]s: a newer version, or at the same version
//! the preferred (installed) copy, takes over, asking the running one to
//! quit with [`send`] and killing it if it has not gone in a few seconds.
//! Otherwise it asks the running one to come forward and exits.
//!
//! The requests are a small file in the same data folder, which the running
//! copy looks for with [`watch`]. No socket, so no firewall prompt, and only
//! the person's own account can write there.
//!
//! Copies from before this existed write nothing. [`legacy`] finds them by
//! their program's name, in the person's own session, so the service, the
//! SYSTEM copies and root's copy at the sign in screen are never touched.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One running copy, as it announces itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copy {
    pub pid: u32,
    pub version: String,
    pub exe: PathBuf,
}

impl Copy {
    /// This process, as `version`.
    pub fn this(version: &str) -> Self {
        Self {
            pid: std::process::id(),
            version: version.to_owned(),
            exe: std::env::current_exe().unwrap_or_default(),
        }
    }
}

/// What a starting copy does about one that runs already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Ask the running copy to quit, and run instead.
    Replace,
    /// Bring the running copy forward, and exit.
    Defer,
}

/// The numbers of a version, `0.37.1-rc.2` as `[0, 37, 1]`. Anything after
/// the numbers is ignored.
pub fn version_key(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()
        .unwrap_or_default()
        .split('.')
        .map_while(|part| part.parse().ok())
        .collect()
}

/// Whether `me` should replace `them`. A newer version always does, so a
/// download of the next release can run and offer to update the installed
/// copy. At the same version the preferred copy does, and otherwise the
/// one running stays.
pub fn decide(me: &Copy, them: &Copy, preferred: &Path) -> Decision {
    decide_with(me, them, preferred, crate::autostart::same_path)
}

/// [`decide`] with the path comparison given.
pub fn decide_with(
    me: &Copy,
    them: &Copy,
    preferred: &Path,
    same: impl Fn(&Path, &Path) -> bool,
) -> Decision {
    match version_key(&me.version).cmp(&version_key(&them.version)) {
        Ordering::Greater => Decision::Replace,
        Ordering::Less => Decision::Defer,
        Ordering::Equal => {
            if same(&me.exe, preferred) && !same(&them.exe, preferred) {
                Decision::Replace
            } else {
                Decision::Defer
            }
        }
    }
}

/// What one copy asks of the running one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Request {
    /// Come forward: the person opened the app again.
    Show,
    /// Quit, a newer or the preferred copy takes over.
    Quit,
    /// Come forward on the Permissions page: DeskVNC's Get help asked.
    Permissions,
}

fn info_file(dir: &Path, app: &str) -> PathBuf {
    dir.join(format!("{app}-running.json"))
}
fn request_file(dir: &Path, app: &str) -> PathBuf {
    dir.join(format!("{app}-request"))
}

/// Say which copy runs now, for the next copy that starts.
pub fn announce(dir: &Path, app: &str, copy: &Copy) -> std::io::Result<()> {
    let body = serde_json::to_vec(copy).map_err(std::io::Error::other)?;
    write_atomic(&info_file(dir, app), &body)
}
/// Which copy said it runs, if any did.
pub fn announced(dir: &Path, app: &str) -> Option<Copy> {
    serde_json::from_slice(&std::fs::read(info_file(dir, app)).ok()?).ok()
}
/// Take this copy's announcement away as it quits, if it is still this
/// copy's.
pub fn withdraw(dir: &Path, app: &str) {
    if announced(dir, app).is_some_and(|c| c.pid == std::process::id()) {
        let _ = std::fs::remove_file(info_file(dir, app));
    }
}

/// Ask the running copy for something.
pub fn send(dir: &Path, app: &str, request: Request) -> std::io::Result<()> {
    let body = serde_json::to_vec(&request).map_err(std::io::Error::other)?;
    write_atomic(&request_file(dir, app), &body)
}
/// A request waiting for this copy, taken so it is acted on once.
pub fn take(dir: &Path, app: &str) -> Option<Request> {
    let path = request_file(dir, app);
    let body = std::fs::read(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    serde_json::from_slice(&body).ok()
}
/// Look for requests on a thread of its own for as long as the process
/// runs, and hand each to `on`. A request left from before this copy
/// started is thrown away first.
pub fn watch(dir: PathBuf, app: &'static str, on: impl Fn(Request) + Send + 'static) {
    let _ = take(&dir, app);
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(300));
            if let Some(request) = take(&dir, app) {
                on(request);
            }
        }
    });
}

fn write_atomic(path: &Path, body: &[u8]) -> std::io::Result<()> {
    let partial = path.with_extension(format!("{}.partial", std::process::id()));
    std::fs::write(&partial, body)?;
    std::fs::rename(&partial, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&partial);
    })
}

/// Whether `copy` still runs: its process is there and runs its program.
pub fn alive(copy: &Copy) -> bool {
    let Some(sys) = processes() else {
        return false;
    };
    sys.process(sysinfo::Pid::from_u32(copy.pid))
        .is_some_and(|p| match p.exe() {
            Some(exe) => crate::autostart::same_path(exe, &copy.exe) || replaced(exe, &copy.exe),
            // Not readable: the name is the best there is.
            None => copy.exe.file_name().is_some_and(|name| p.name() == name),
        })
}

/// Whether a process running `now` runs the program that was at `was`
/// before an update put a new one there: on Windows the running program is
/// moved aside to `<name>.old-<pid>.exe` beside it, and on Linux it was
/// renamed over, so the kernel names it `<path> (deleted)`. Without this
/// the copy still running the old program looked gone, and the new one
/// waited for it instead of taking over.
pub fn replaced(now: &Path, was: &Path) -> bool {
    let now_text = now.to_string_lossy();
    if let Some(path) = now_text.strip_suffix(" (deleted)") {
        return crate::autostart::same_path(Path::new(path), was);
    }
    let (Some(stem), Some(name), true) = (
        was.file_stem().map(|s| s.to_string_lossy().to_lowercase()),
        now.file_name().map(|s| s.to_string_lossy().to_lowercase()),
        now.parent().zip(was.parent()).is_some_and(|(a, b)| a == b),
    ) else {
        return false;
    };
    name.starts_with(&format!("{stem}.old-")) && name.ends_with(".exe")
}

/// End the process `pid` at once. `false` when it could not be.
pub fn kill(pid: u32) -> bool {
    processes()
        .and_then(|sys| sys.process(sysinfo::Pid::from_u32(pid)).map(|p| p.kill()))
        .unwrap_or(false)
}

/// Whether process `pid` is gone.
pub fn gone(pid: u32) -> bool {
    processes().is_some_and(|sys| sys.process(sysinfo::Pid::from_u32(pid)).is_none())
}

/// Another running copy, found by its program.
#[derive(Clone, Debug)]
pub struct Found {
    pub pid: u32,
    pub exe: PathBuf,
    /// Seconds since it started.
    pub age: u64,
}

/// Copies of an app running as this person in this session, other than
/// this process, whose program `is_app` recognises and whose command line
/// holds none of `roles` (the service, the copies at the sign in screen and
/// one shot steps, which are left alone).
pub fn legacy(is_app: impl Fn(&Path) -> bool, roles: &[&str]) -> Vec<Found> {
    let Some(sys) = processes() else {
        return Vec::new();
    };
    let me = sysinfo::Pid::from_u32(std::process::id());
    let Some(own) = sys.process(me) else {
        return Vec::new();
    };
    let user = own.user_id().cloned();
    let session = own.session_id();
    sys.processes()
        .iter()
        .filter(|(pid, _)| **pid != me)
        // Linux lists each thread beside the processes, under an ID of its
        // own and with its process's program. Counted as a copy, this
        // process's own threads looked like an older one, and ending one
        // ended the app some 15 seconds after it started.
        .filter(|(_, p)| p.thread_kind().is_none())
        .filter_map(|(pid, p)| {
            let exe = p.exe()?;
            let cmd: Vec<String> = p
                .cmd()
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            // A session on Windows is a sign in; elsewhere it is a process
            // group, which a copy opened from a terminal does not share.
            let same_session = !cfg!(windows) || p.session_id() == session;
            let ours = user.is_some() && p.user_id().cloned() == user && same_session;
            (ours && is_app(exe) && !has_role(&cmd, roles)).then(|| Found {
                pid: pid.as_u32(),
                exe: exe.to_path_buf(),
                age: p.run_time(),
            })
        })
        .collect()
}

/// Whether a command line carries one of `roles`.
pub fn has_role(cmd: &[String], roles: &[&str]) -> bool {
    cmd.iter().skip(1).any(|a| roles.contains(&a.as_str()))
}

fn processes() -> Option<sysinfo::System> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, UpdateKind};
    let mut sys = sysinfo::System::new().ok()?;
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_user(UpdateKind::OnlyIfNotSet)
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_cmd(UpdateKind::OnlyIfNotSet),
    );
    Some(sys)
}

/// Where DeskVNC Support's installed copies live on this computer, most
/// preferred first, whether or not they are there: the copy the service
/// runs, then the person's own installed copy.
pub fn support_copies() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    support_copies_in(
        var("ProgramFiles").as_deref(),
        var("LOCALAPPDATA").as_deref(),
        var("HOME").as_deref(),
        var("XDG_DATA_HOME").filter(|p| p.is_absolute()).as_deref(),
    )
}

/// [`support_copies`] for the folders given.
pub fn support_copies_in(
    program_files: Option<&Path>,
    local_app_data: Option<&Path>,
    home: Option<&Path>,
    xdg_data: Option<&Path>,
) -> Vec<PathBuf> {
    let mut copies = Vec::new();
    if cfg!(windows) {
        let exe = |base: PathBuf| base.join("DeskVNC Support").join("DeskVNC Support.exe");
        copies.extend(program_files.map(|p| exe(p.to_path_buf())));
        copies.extend(local_app_data.map(|l| exe(l.join("Programs"))));
    } else if cfg!(target_os = "macos") {
        let inside = |apps: PathBuf| apps.join("DeskVNC Support.app/Contents/MacOS/boundary");
        copies.push(inside(PathBuf::from("/Applications")));
        copies.extend(home.map(|h| inside(h.join("Applications"))));
    } else {
        // Where `deskvnc-support --install` copies the program.
        let data = xdg_data
            .map(Path::to_path_buf)
            .or_else(|| home.map(|h| h.join(".local/share")));
        if let Some(data) = data {
            let folder = data.join("deskvnc-support");
            copies.push(folder.join("deskvnc-support"));
            copies.push(folder.join("deskvnc-support.AppImage"));
        }
    }
    copies
}

/// What DeskVNC Support's program carries, followed by its version and `;`,
/// so its version can be read without running it. Copies from before
/// 0.37.1 carry nothing, and do not know `--status-json` or `--set-up`:
/// run with a flag they do not know, they open as the app instead.
pub const SUPPORT_VERSION_MARK: &[u8] = b"DESKVNC_SUPPORT_VERSION=";

/// The version a copy of DeskVNC Support says it is, read from its file,
/// never by running it. `None` for a copy from before the mark existed.
pub fn support_version(exe: &Path) -> Option<String> {
    use std::sync::Mutex;
    type Seen = (PathBuf, Option<std::time::SystemTime>, u64);
    static CACHE: Mutex<Vec<(Seen, Option<String>)>> = Mutex::new(Vec::new());
    let meta = std::fs::metadata(exe).ok()?;
    let key: Seen = (exe.to_path_buf(), meta.modified().ok(), meta.len());
    if let Some((_, found)) = CACHE.lock().ok()?.iter().find(|(k, _)| *k == key) {
        return found.clone();
    }
    let found = version_in(&std::fs::read(exe).ok()?);
    if let Ok(mut cache) = CACHE.lock() {
        cache.push((key, found.clone()));
    }
    found
}

/// The version after [`SUPPORT_VERSION_MARK`] in `bytes`: digits and dots
/// up to `;`. The mark alone, as the code that looks for it holds it, is
/// passed over.
pub fn version_in(bytes: &[u8]) -> Option<String> {
    let mark = SUPPORT_VERSION_MARK;
    let mut from = 0;
    while let Some(at) = bytes[from..].windows(mark.len()).position(|w| w == mark) {
        let start = from + at + mark.len();
        let rest = &bytes[start..bytes.len().min(start + 32)];
        if let Some(end) = rest.iter().position(|b| *b == b';') {
            let version = &rest[..end];
            if !version.is_empty() && version.iter().all(|b| b.is_ascii_digit() || *b == b'.') {
                return String::from_utf8(version.to_vec()).ok();
            }
        }
        from = start;
    }
    windows_resource_version(bytes)
}

/// The ProductVersion of a Windows version resource that names DeskVNC
/// Support, which its Windows builds carry as well. Strings there are
/// UTF-16, the value padded to four bytes after the key.
fn windows_resource_version(bytes: &[u8]) -> Option<String> {
    let utf16 = |s: &str| {
        s.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<u8>>()
    };
    let find = |needle: &[u8]| bytes.windows(needle.len()).position(|w| w == needle);
    find(&utf16("DeskVNC Support"))?;
    let mut key = utf16("ProductVersion");
    key.extend_from_slice(&[0, 0]);
    let at = find(&key)? + key.len();
    let rest = &bytes[at..bytes.len().min(at + 64)];
    let start = rest.iter().position(|b| *b != 0)?;
    let version: String = rest[start..]
        .as_chunks::<2>()
        .0
        .iter()
        .map_while(|[low, high]| {
            (*high == 0 && (low.is_ascii_digit() || *low == b'.')).then_some(*low as char)
        })
        .collect();
    (!version.is_empty()).then_some(version)
}

/// The installed copy of DeskVNC Support to use, if there is one.
pub fn installed_support() -> Option<PathBuf> {
    support_copies().into_iter().find(|p| p.is_file())
}

/// The copy of DeskVNC Support running for this person now, if it says so
/// (versions from 0.37.1 on do).
pub fn running_support() -> Option<Copy> {
    let dir = crate::platform::data_dir().ok()?;
    announced(&dir, "support").filter(alive)
}

/// Wait up to `most` for `done`, looking every quarter second.
pub fn wait_for(most: Duration, mut done: impl FnMut() -> bool) -> bool {
    let until = std::time::Instant::now() + most;
    loop {
        if done() {
            return true;
        }
        if std::time::Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_own_threads_are_not_another_copy() {
        let me = std::env::current_exe().unwrap();
        let (stop, wait) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = wait.recv();
        });
        let found = legacy(|exe| exe == me, &[]);
        drop(stop);
        thread.join().unwrap();
        // Another run of these tests may be going on beside this one, so
        // only this process's threads are looked for.
        #[cfg(target_os = "linux")]
        for copy in &found {
            assert!(
                !Path::new(&format!("/proc/self/task/{}", copy.pid)).exists(),
                "thread {} was taken for another copy",
                copy.pid
            );
        }
        #[cfg(not(target_os = "linux"))]
        let _ = found;
    }

    fn copy(version: &str, exe: &str) -> Copy {
        Copy {
            pid: 1,
            version: version.into(),
            exe: exe.into(),
        }
    }
    const INSTALLED: &str = r"C:\Program Files\DeskVNC Support\DeskVNC Support.exe";
    const DOWNLOAD: &str =
        r"C:\Users\someone\Downloads\DeskVNC-Support-Windows (1)\DeskVNC Support.exe";

    fn decide(me: &Copy, them: &Copy) -> Decision {
        decide_with(me, them, Path::new(INSTALLED), |a, b| a == b)
    }

    #[test]
    fn support_is_looked_for_where_it_installs() {
        let copies = support_copies_in(
            Some(Path::new(r"C:\Program Files")),
            Some(Path::new(r"C:\Users\someone\AppData\Local")),
            Some(Path::new("/home/someone")),
            None,
        );
        if cfg!(windows) {
            assert_eq!(
                copies,
                vec![
                    PathBuf::from(r"C:\Program Files\DeskVNC Support\DeskVNC Support.exe"),
                    PathBuf::from(
                        r"C:\Users\someone\AppData\Local\Programs\DeskVNC Support\DeskVNC Support.exe"
                    ),
                ]
            );
        } else if cfg!(target_os = "macos") {
            assert_eq!(
                copies,
                vec![
                    PathBuf::from("/Applications/DeskVNC Support.app/Contents/MacOS/boundary"),
                    PathBuf::from(
                        "/home/someone/Applications/DeskVNC Support.app/Contents/MacOS/boundary"
                    ),
                ]
            );
        } else {
            assert_eq!(
                copies[0],
                PathBuf::from("/home/someone/.local/share/deskvnc-support/deskvnc-support")
            );
        }
    }

    #[test]
    fn a_version_is_read_from_the_program_without_running_it() {
        let mut program = b"MZ junk DESKVNC_SUPPORT_VERSION= more junk".to_vec();
        // The mark alone, as the searching code holds it, is not a version.
        assert_eq!(version_in(&program), None);
        program.extend_from_slice(b" xx DESKVNC_SUPPORT_VERSION=0.37.1; tail");
        assert_eq!(version_in(&program).as_deref(), Some("0.37.1"));
        assert_eq!(version_in(b"nothing here"), None);
        assert_eq!(version_in(b"DESKVNC_SUPPORT_VERSION=abc;"), None);
        // A Windows version resource that names DeskVNC Support.
        let utf16 = |s: &str| {
            s.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<u8>>()
        };
        let mut resource = utf16("ProductName");
        resource.extend_from_slice(&[0, 0]);
        resource.extend(utf16("DeskVNC Support"));
        resource.extend_from_slice(&[0, 0]);
        resource.extend(utf16("ProductVersion"));
        resource.extend_from_slice(&[0, 0, 0, 0]);
        resource.extend(utf16("0.37.1"));
        resource.extend_from_slice(&[0, 0]);
        assert_eq!(version_in(&resource).as_deref(), Some("0.37.1"));
        // Another program's resource is not DeskVNC Support's.
        let other: Vec<u8> = resource
            .iter()
            .map(|b| if *b == b'D' { b'X' } else { *b })
            .collect();
        assert_eq!(version_in(&other), None);
    }

    #[test]
    fn a_copy_still_running_the_program_an_update_replaced_is_known() {
        let was = Path::new(r"C:\Program Files\DeskVNC Support\DeskVNC Support.exe");
        assert!(replaced(
            Path::new(r"C:\Program Files\DeskVNC Support\DeskVNC Support.old-4896.exe"),
            was
        ));
        assert!(!replaced(
            Path::new(r"C:\Users\someone\Downloads\DeskVNC Support.old-4896.exe"),
            was
        ));
        assert!(!replaced(
            Path::new(r"C:\Program Files\DeskVNC Support\other.exe"),
            was
        ));
        let linux = Path::new("/home/someone/.local/share/deskvnc-support/deskvnc-support");
        assert!(replaced(
            Path::new("/home/someone/.local/share/deskvnc-support/deskvnc-support (deleted)"),
            linux
        ));
        assert!(!replaced(linux, linux));
    }

    #[test]
    fn versions_compare_by_their_numbers() {
        assert_eq!(version_key("0.37.0"), vec![0, 37, 0]);
        assert_eq!(version_key("v0.37.1-rc.2"), vec![0, 37, 1]);
        assert!(version_key("0.37.10") > version_key("0.37.9"));
        assert!(version_key("0.38.0") > version_key("0.37.99"));
    }

    #[test]
    fn a_newer_copy_takes_over_wherever_it_runs_from() {
        // The next release, opened from Downloads, replaces the installed
        // copy, so it can offer to update that copy.
        assert_eq!(
            decide(&copy("0.37.1", DOWNLOAD), &copy("0.37.0", INSTALLED)),
            Decision::Replace
        );
        // The field report: the installed 0.37 replaces a 0.36 download.
        assert_eq!(
            decide(&copy("0.37.0", INSTALLED), &copy("0.36.16", DOWNLOAD)),
            Decision::Replace
        );
        // And an old download started at sign in steps aside.
        assert_eq!(
            decide(&copy("0.36.16", DOWNLOAD), &copy("0.37.0", INSTALLED)),
            Decision::Defer
        );
    }

    #[test]
    fn at_the_same_version_the_installed_copy_wins() {
        assert_eq!(
            decide(&copy("0.37.1", INSTALLED), &copy("0.37.1", DOWNLOAD)),
            Decision::Replace
        );
        assert_eq!(
            decide(&copy("0.37.1", DOWNLOAD), &copy("0.37.1", INSTALLED)),
            Decision::Defer
        );
        // Opening the same copy again brings the running one forward.
        assert_eq!(
            decide(&copy("0.37.1", INSTALLED), &copy("0.37.1", INSTALLED)),
            Decision::Defer
        );
        assert_eq!(
            decide(&copy("0.37.1", DOWNLOAD), &copy("0.37.1", DOWNLOAD)),
            Decision::Defer
        );
    }

    #[test]
    fn the_service_and_its_system_copies_are_never_counted() {
        let roles = ["--service", "--login-screen", "--secure-desktop", "--setup"];
        let cmd = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert!(has_role(&cmd(&[INSTALLED, "--service", "x"]), &roles));
        assert!(has_role(&cmd(&[INSTALLED, "--secure-desktop"]), &roles));
        assert!(!has_role(&cmd(&[INSTALLED, "--background"]), &roles));
        assert!(!has_role(&cmd(&[INSTALLED]), &roles));
        // The program's own path is not an argument.
        assert!(!has_role(&cmd(&["--service"]), &roles));
    }

    #[test]
    fn requests_and_announcements_go_through_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(take(dir.path(), "x"), None);
        send(dir.path(), "x", Request::Quit).unwrap();
        assert_eq!(take(dir.path(), "x"), Some(Request::Quit));
        // Taken once.
        assert_eq!(take(dir.path(), "x"), None);
        let me = Copy::this("1.2.3");
        announce(dir.path(), "x", &me).unwrap();
        assert_eq!(announced(dir.path(), "x"), Some(me.clone()));
        assert!(alive(&me));
        withdraw(dir.path(), "x");
        assert_eq!(announced(dir.path(), "x"), None);
        assert!(!gone(std::process::id()));
    }
}
