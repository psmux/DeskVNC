//! Bitwarden, through its official command line client `bw`.
//!
//! The CLI is the supported way for another program to read a Bitwarden
//! vault: it does the sign in, the sync and the decryption, and works the
//! same against bitwarden.com, a self hosted server and Vaultwarden. This
//! module only runs it and reads its JSON.
//!
//! What crosses the process boundary, and how:
//!
//! - The master password goes to `bw unlock` in an environment variable of
//!   that one child (`--passwordenv`), never on its command line, where any
//!   process of the same user could read it.
//! - `bw unlock --raw` answers with a session key. It is kept in memory for
//!   this run, wiped by [`Bitwarden::lock`], and handed to later calls as
//!   `BW_SESSION` in their environment, again never as an argument.
//! - Signing in (`bw login`) is not done here. It may need two step login,
//!   single sign on or a new device approval, which the CLI already handles
//!   in a terminal. Until somebody has, the provider reports
//!   [`ProviderState::SignedOut`] and says what to run.
//!
//! Every call passes `--nointeraction`, so a `bw` that wants to ask a
//! question fails with a message instead of waiting on a prompt nobody can
//! see.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use zeroize::Zeroizing;

use super::{
    ProviderState, ProviderStatus, SecretProvider, VaultItem, VaultLogin, VaultTarget, MAX_TARGETS,
};
use crate::{Error, Result};

const NAME: &str = "Bitwarden";
const PASSWORD_ENV: &str = "DESKVNC_BW_PASSWORD";
const SESSION_ENV: &str = "BW_SESSION";
/// Set to the full path of `bw` when it is somewhere the search below does
/// not look.
const PROGRAM_ENV: &str = "DESKVNC_BW";
/// Bitwarden's cipher type for a login. Cards, identities and notes have no
/// password to sign in with.
const LOGIN_TYPE: u64 = 1;

/// What one run of `bw` produced. `stdout` is wiped on drop because for
/// `get item` it is the item, password included.
pub struct BwOutput {
    pub success: bool,
    pub stdout: Zeroizing<String>,
    pub stderr: String,
}

/// Runs `bw`. A trait so the provider's logic is tested against recorded
/// answers rather than against somebody's real vault.
pub trait BwRunner: Send + Sync {
    /// `Err` with [`std::io::ErrorKind::NotFound`] means `bw` is not
    /// installed.
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> std::io::Result<BwOutput>;
}

/// The real `bw`, found on every call so installing it does not need a
/// restart of the app. `program` is set only by the live tests, to run a
/// stand-in shaped like the real one.
struct BwCli {
    program: Option<PathBuf>,
}

impl BwRunner for BwCli {
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> std::io::Result<BwOutput> {
        let program = self.program.clone().or_else(find_bw).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "the bw command was not found")
        })?;
        let mut command = Command::new(&program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(path) = child_path(std::env::var_os("PATH").as_deref(), program.parent()) {
            command.env("PATH", path);
        }
        for (key, value) in env {
            command.env(key, value);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: without it every call flashes a console.
            command.creation_flags(0x0800_0000);
        }
        let (status, mut stdout, stderr) = run_bounded(command, timeout_for(args))?;
        // Moved out of its wiping wrapper only to be put straight into
        // another: valid UTF-8 is converted in place, without a copy.
        let stdout = match String::from_utf8(std::mem::take(&mut *stdout)) {
            Ok(text) => text,
            Err(e) => {
                let mut bytes = e.into_bytes();
                let text = String::from_utf8_lossy(&bytes).into_owned();
                zeroize::Zeroize::zeroize(&mut bytes);
                text
            }
        };
        Ok(BwOutput {
            success: status.success(),
            stdout: Zeroizing::new(stdout),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

/// How long one `bw` call may take before it is killed.
///
/// Everything except `sync` reads the local copy of the vault and is done in
/// a second or two; the limit is for a `bw` that has stopped (a server that
/// accepts the connection and never answers, a prompt `--nointeraction` did
/// not suppress). `sync` is the one call that waits on the network by design
/// and is best effort, so it gets less: an unlock must not hang on it.
fn timeout_for(args: &[&str]) -> Duration {
    match args.first() {
        Some(&"sync") => Duration::from_secs(15),
        _ => Duration::from_secs(45),
    }
}

/// Run `command` to completion, or kill it at `limit`.
///
/// `Command::output` waits for ever, and this runs inside a connect and
/// inside the unlock dialog, where "for ever" is a window that never comes
/// back. The pipes are drained on two threads while this one polls, since a
/// child that fills a pipe nobody reads would never exit either.
///
/// What the threads read is `Zeroizing`, because for `get item` it is a
/// password, and because on a timeout they are left to finish on their own:
/// `bw` is usually `bw.cmd` starting `node`, the pipes stay open until the
/// last process holding them is gone, and waiting for that here would be the
/// very hang this exists to end.
fn run_bounded(
    mut command: Command,
    limit: Duration,
) -> std::io::Result<(std::process::ExitStatus, Zeroizing<Vec<u8>>, Vec<u8>)> {
    use std::io::Read;

    let mut child = command.spawn()?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Zeroizing::new(Vec::new());
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );

    let status = wait_or_kill(&mut child, limit)?;
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr
        .join()
        .map(|bytes| bytes.to_vec())
        .unwrap_or_default();
    Ok((status, stdout, stderr))
}

/// The two things [`wait_or_kill`] does to a child process. A trait so the
/// paths that end in a kill can be tested with a child that misbehaves on
/// demand, which a real process will not do reliably.
trait Waitable {
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>>;
    fn kill_tree(&mut self);
}

impl Waitable for std::process::Child {
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        std::process::Child::try_wait(self)
    }
    fn kill_tree(&mut self) {
        kill_tree(self);
    }
}

/// Wait for `child` until `limit`. Every way out other than the child
/// exiting on its own kills it first: running out of time, and also an error
/// from asking whether it has exited. A `bw` left running is a vault left
/// open with nothing that will ever reap it.
fn wait_or_kill(
    child: &mut impl Waitable,
    limit: Duration,
) -> std::io::Result<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(e) => {
                child.kill_tree();
                return Err(e);
            }
        }
        if Instant::now() >= deadline {
            child.kill_tree();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the bw command did not answer in time",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Stop a child and what it started.
///
/// Killing `bw.cmd` alone stops the command interpreter and leaves the `node`
/// it launched running, with the vault open. Windows has no process group to
/// signal, so the tree is taken down by `taskkill`; elsewhere `bw` is one
/// process and killing it is enough.
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Where `bw` is: `DESKVNC_BW`, then `PATH`, then the places a package
/// manager puts it that an app started from a dock or a menu has no `PATH`
/// entry for.
fn find_bw() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(PROGRAM_ENV).map(PathBuf::from) {
        if path.is_file() {
            return Some(path);
        }
    }
    // npm installs `bw.cmd` on Windows; the standalone download is `bw.exe`.
    let names: &[&str] = if cfg!(windows) {
        &["bw.exe", "bw.cmd", "bw.bat"]
    } else {
        &["bw"]
    };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    if cfg!(unix) {
        dirs.extend(
            [
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/snap/bin",
                "/usr/bin",
            ]
            .iter()
            .map(PathBuf::from),
        );
    }
    dirs.iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
}

/// Where a package manager keeps `node`, for [`child_path`].
const NODE_DIRS: [&str; 4] = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"];

/// `PATH` for the `bw` child: the directory `bw` was found in, then what this
/// process has, then where a package manager keeps `node`.
///
/// `bw` from npm or from Homebrew is a script that starts
/// `#!/usr/bin/env node`. Finding it in a directory that an app opened from
/// the Dock has no `PATH` entry for, which is why [`find_bw`] looks beyond
/// `PATH` at all, is then not enough: `env` looks for `node` on the `PATH`
/// the child was given, and every call ended as
/// "env: node: No such file or directory". The shell makes the same repair
/// before it runs `claude` (`augmented_path` in `src-tauri/src/agent`).
///
/// `None` on Windows, where a process started from the Start menu has the
/// user's whole `PATH` and there is nothing to repair.
fn child_path(path_var: Option<&OsStr>, bw_dir: Option<&Path>) -> Option<OsString> {
    if cfg!(windows) {
        return None;
    }
    std::env::join_paths(child_dirs(path_var, bw_dir, &NODE_DIRS)).ok()
}

/// The directories of [`child_path`], in order and each once.
fn child_dirs(path_var: Option<&OsStr>, bw_dir: Option<&Path>, extra: &[&str]) -> Vec<PathBuf> {
    let found = bw_dir.map(Path::to_path_buf);
    let inherited: Vec<PathBuf> = path_var
        .map(|path| std::env::split_paths(path).collect())
        .unwrap_or_default();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in found
        .into_iter()
        .chain(inherited)
        .chain(extra.iter().map(PathBuf::from))
    {
        // An empty entry is the current directory, which is nowhere to go
        // looking for a program to run.
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

pub struct Bitwarden {
    runner: Box<dyn BwRunner>,
    /// The key `bw unlock` returned, while the vault is unlocked by us.
    session: Mutex<Option<Zeroizing<String>>>,
}

impl Default for Bitwarden {
    fn default() -> Self {
        Self::new()
    }
}

impl Bitwarden {
    pub fn new() -> Self {
        Self::with_runner(Box::new(BwCli { program: None }))
    }

    /// A provider that runs `bw` through `runner`, for tests.
    pub fn with_runner(runner: Box<dyn BwRunner>) -> Self {
        Self {
            runner,
            session: Mutex::new(None),
        }
    }

    /// The session key held right now, for one call and for [`Self::forget`].
    fn session_key(&self) -> Option<Zeroizing<String>> {
        self.session.lock().clone()
    }

    /// Forget `used`, the key a call that found the vault locked ran with.
    ///
    /// Only that key: an unlock that finished while the call was running has
    /// stored a new one, and clearing it would lock the vault again straight
    /// after the person unlocked it.
    fn forget(&self, used: Option<&Zeroizing<String>>) {
        let mut held = self.session.lock();
        if held.as_ref().map(|k| k.as_str()) == used.map(|k| k.as_str()) {
            *held = None;
        }
    }

    /// Run `bw <args> --nointeraction` with `key`, the session key of ours to
    /// use, if any.
    ///
    /// With no key of ours the child still inherits the app's environment, so
    /// a `BW_SESSION` the person exported before starting DeskVNC is used as
    /// it stands.
    fn bw(&self, key: Option<&str>, args: &[&str], extra_env: &[(&str, &str)]) -> Result<BwOutput> {
        let mut env: Vec<(&str, &str)> = extra_env.to_vec();
        if let Some(key) = key {
            env.push((SESSION_ENV, key));
        }
        let mut full: Vec<&str> = args.to_vec();
        full.push("--nointeraction");
        self.runner.run(&full, &env).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                provider_error(NOT_INSTALLED)
            } else if e.kind() == std::io::ErrorKind::TimedOut {
                provider_error(
                    "the bw command did not answer in time; check that Bitwarden's server can be reached",
                )
            } else {
                provider_error(format!("could not run the bw command: {e}"))
            }
        })
    }

    /// Turn a failed `bw` call into the error the person should read.
    fn failure(&self, out: &BwOutput, used: Option<&Zeroizing<String>>) -> Error {
        let said = out.stderr.to_lowercase();
        if said.contains("not logged in") || said.contains("unauthenticated") {
            return provider_error(SIGNED_OUT);
        }
        if said.contains("locked") || said.contains("master password") {
            // The key this call ran with no longer opens the vault.
            self.forget(used);
            return Error::ProviderLocked {
                provider: NAME.to_string(),
            };
        }
        provider_error(first_line(&out.stderr).unwrap_or("the bw command failed"))
    }
}

const NOT_INSTALLED: &str =
    "the Bitwarden command line client (bw) is not installed on this computer";
const SIGNED_OUT: &str =
    "nobody is signed in to the Bitwarden command line client; run `bw login` in a terminal once";

fn provider_error(message: impl Into<String>) -> Error {
    Error::Provider {
        provider: NAME.to_string(),
        message: message.into(),
    }
}

fn first_line(text: &str) -> Option<&str> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.clone().next()?;
    Some(lines.find(|line| !is_sdk_log(line)).unwrap_or(first))
}

/// A log line from the Rust SDK inside `bw` (2026.x), such as
/// `ERROR bitwarden_crypto::keys::master_key: error=...`: a level, then a
/// module path. It goes to stderr ahead of the message meant for people.
fn is_sdk_log(line: &str) -> bool {
    let mut words = line.split_whitespace();
    matches!(
        words.next(),
        Some("ERROR" | "WARN" | "INFO" | "DEBUG" | "TRACE")
    ) && words
        .next()
        .is_some_and(|module| module.contains("::") && module.ends_with(':'))
}

/// The JSON document in `bw`'s output. It prints one, but a warning line can
/// come before it (an outdated client says so on every call).
fn json_from(text: &str, open: char) -> &str {
    text.find(open).map_or(text, |at| &text[at..])
}

/// `bw status`, the fields read.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusReply {
    status: String,
    #[serde(default)]
    user_email: Option<String>,
}

/// One item of `bw list items`, the fields read. The password is in the
/// reply and is never deserialized: a field that is not named here is
/// skipped by serde without being copied.
#[derive(serde::Deserialize)]
struct ListedItem {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(rename = "type", default)]
    kind: u64,
    #[serde(default)]
    login: Option<ListedLogin>,
}

#[derive(serde::Deserialize)]
struct ListedLogin {
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    uris: Option<Vec<ListedUri>>,
}

/// One login URI. Its `match` setting is not read: DeskVNC matches by host
/// itself (see `super::rank_near`).
#[derive(serde::Deserialize)]
struct ListedUri {
    #[serde(default)]
    uri: Option<String>,
}

/// The machines a login's URIs name, in the item's order, each once, at most
/// [`MAX_TARGETS`].
fn targets_of(uris: Option<Vec<ListedUri>>) -> Vec<VaultTarget> {
    let mut out: Vec<VaultTarget> = Vec::new();
    for target in uris
        .unwrap_or_default()
        .into_iter()
        .filter_map(|u| VaultTarget::parse(u.uri.as_deref()?))
    {
        if out.len() == MAX_TARGETS {
            break;
        }
        if !out.contains(&target) {
            out.push(target);
        }
    }
    out
}

/// `bw get item`, the fields read.
#[derive(serde::Deserialize)]
struct FetchedItem {
    #[serde(default)]
    login: Option<FetchedLogin>,
}

#[derive(serde::Deserialize)]
struct FetchedLogin {
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
}

/// An item id is a UUID, written the way Bitwarden writes one.
///
/// It reaches `bw` as an argument, and it comes out of the profile database,
/// which is stored in clear. Two things follow. Anything that could be read
/// as an option or mean something to a shell is refused before a process is
/// started. And anything that is not exactly an id is refused too, because
/// `bw get item` given a word that is not an id SEARCHES for it by name: a
/// row holding `"itemId":"github"` would sign this computer in with whichever
/// login in the vault is called that. The length is checked because the UUID
/// parser also takes the braced, URN and unhyphenated spellings, none of
/// which `bw` reads as an id.
fn valid_item_id(id: &str) -> bool {
    id.len() == 36 && uuid::Uuid::try_parse(id).is_ok()
}

impl SecretProvider for Bitwarden {
    fn id(&self) -> &'static str {
        "bitwarden"
    }

    fn name(&self) -> &'static str {
        NAME
    }

    fn status(&self) -> ProviderStatus {
        let key = self.session_key();
        let out = match self.bw(key.as_deref().map(String::as_str), &["status"], &[]) {
            Ok(out) => out,
            Err(Error::Provider { message, .. }) if message == NOT_INSTALLED => {
                return ProviderStatus::new(ProviderState::NotInstalled).with_detail(
                    "Install the Bitwarden command line client (bw) and sign in with `bw login`.",
                );
            }
            Err(e) => return ProviderStatus::new(ProviderState::Error).with_detail(e.to_string()),
        };
        let reply: StatusReply = match serde_json::from_str(json_from(&out.stdout, '{')) {
            Ok(reply) => reply,
            Err(_) => {
                return ProviderStatus::new(ProviderState::Error).with_detail(
                    first_line(&out.stderr)
                        .unwrap_or("the bw command answered with something unexpected")
                        .to_string(),
                );
            }
        };
        let state = match reply.status.as_str() {
            "unlocked" => ProviderState::Ready,
            "locked" => {
                // Locked from somewhere else (`bw lock`, a vault timeout): the
                // key we kept is dead, and keeping it would only make the
                // next call fail more confusingly.
                self.forget(key.as_ref());
                ProviderState::Locked
            }
            "unauthenticated" => ProviderState::SignedOut,
            other => {
                return ProviderStatus::new(ProviderState::Error)
                    .with_detail(format!("the bw command reported the status {other:?}"));
            }
        };
        ProviderStatus {
            state,
            account: reply.user_email.filter(|email| !email.is_empty()),
            detail: (state == ProviderState::SignedOut)
                .then(|| "Run `bw login` in a terminal once, then unlock here.".to_string()),
        }
    }

    fn unlock(&self, master_password: &str) -> Result<()> {
        // Drop our key first: with it in the environment `bw unlock` would
        // answer for the already open vault whatever was typed.
        *self.session.lock() = None;
        // `bw` takes an empty `--passwordenv` for an unset one and says so
        // in words about environment variables.
        if master_password.is_empty() {
            return Err(provider_error("enter the master password"));
        }
        let out = self.bw(
            None,
            &["unlock", "--raw", "--passwordenv", PASSWORD_ENV],
            &[(PASSWORD_ENV, master_password)],
        )?;
        // The last line, for the reason `json_from` exists: an outdated
        // client prints a notice before its answer, and a key with a notice
        // in front of it opens nothing.
        let key = out
            .stdout
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .unwrap_or("");
        let key = if key.chars().any(char::is_whitespace) {
            ""
        } else {
            key
        };
        if !out.success || key.is_empty() {
            let said = out.stderr.to_lowercase();
            // "Invalid master password." before 2026.x; since the SDK does
            // the unlock, a failed decryption of the vault key.
            return Err(
                if said.contains("invalid master password")
                    || said.contains("decryption operation failed")
                {
                    provider_error("that master password was not accepted")
                } else if said.contains("not logged in") || said.contains("unauthenticated") {
                    provider_error(SIGNED_OUT)
                } else {
                    provider_error(
                        first_line(&out.stderr).unwrap_or("the vault could not be unlocked"),
                    )
                },
            );
        }
        *self.session.lock() = Some(Zeroizing::new(key.to_string()));
        // Pull what changed on the server since the CLI last looked, so a
        // password rotated this morning is the one that is used. Best effort:
        // offline, the local copy is still the right thing to read.
        match self.bw(Some(key), &["sync"], &[]) {
            Ok(out) if out.success => {}
            Ok(out) => tracing::debug!(
                "bitwarden sync after unlock failed: {}",
                first_line(&out.stderr).unwrap_or("no message")
            ),
            Err(e) => tracing::debug!("bitwarden sync after unlock failed: {e}"),
        }
        Ok(())
    }

    fn lock(&self) {
        // Only our own key is forgotten. Running `bw lock` would end every
        // other session of the CLI too, including one in a terminal.
        *self.session.lock() = None;
    }

    fn search(&self, query: &str) -> Result<Vec<VaultItem>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let used = self.session_key();
        // One argument, `--search=<text>`, and never `--search` followed by
        // the text: `bw` parses its arguments with commander, which reads a
        // following argument that starts with `-` as an option of its own.
        // Found against the real CLI: a search for `--session` failed with
        // "option '--search <search>' argument missing", and the text went on
        // to be read as a flag.
        let search = format!("--search={query}");
        let out = self.bw(
            used.as_deref().map(String::as_str),
            &["list", "items", &search],
            &[],
        )?;
        if !out.success {
            return Err(self.failure(&out, used.as_ref()));
        }
        let listed: Vec<ListedItem> = serde_json::from_str(json_from(&out.stdout, '['))
            .map_err(|e| provider_error(format!("the list of items could not be read: {e}")))?;
        // Every login comes back: the caller ranks them by host and cuts the
        // list after that, so a match is never lost behind the first 50.
        Ok(listed
            .into_iter()
            .filter(|item| item.kind == LOGIN_TYPE)
            .map(|item| {
                let (username, uris) = match item.login {
                    Some(login) => (login.username, login.uris),
                    None => (None, None),
                };
                VaultItem {
                    name: item
                        .name
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| "(no name)".to_string()),
                    username: username.filter(|user| !user.trim().is_empty()),
                    targets: targets_of(uris),
                    matches_host: false,
                    id: item.id,
                }
            })
            .collect())
    }

    fn login(&self, item_id: &str) -> Result<VaultLogin> {
        if !valid_item_id(item_id) {
            return Err(provider_error("that is not a Bitwarden item id"));
        }
        let used = self.session_key();
        let out = self.bw(
            used.as_deref().map(String::as_str),
            &["get", "item", item_id],
            &[],
        )?;
        if !out.success {
            let said = out.stderr.to_lowercase();
            if said.contains("not found") {
                return Err(provider_error(
                    "the linked item is no longer in the vault; choose it again in the saved credential",
                ));
            }
            return Err(self.failure(&out, used.as_ref()));
        }
        let item: FetchedItem = serde_json::from_str(json_from(&out.stdout, '{'))
            .map_err(|_| provider_error("the linked item could not be read"))?;
        let login = item
            .login
            .ok_or_else(|| provider_error("the linked item is not a login"))?;
        Ok(VaultLogin {
            username: login.username,
            password: login.password,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// One recorded call: the arguments and the environment `bw` was given.
    #[derive(Clone, Debug)]
    struct Call {
        args: Vec<String>,
        env: Vec<(String, String)>,
    }

    type Answer = Box<dyn Fn(&Call) -> std::io::Result<BwOutput> + Send + Sync>;

    /// A `bw` that answers from a closure and remembers what it was asked.
    struct FakeBw {
        calls: Arc<Mutex<Vec<Call>>>,
        answer: Answer,
    }

    impl BwRunner for FakeBw {
        fn run(&self, args: &[&str], env: &[(&str, &str)]) -> std::io::Result<BwOutput> {
            let call = Call {
                args: args.iter().map(|a| a.to_string()).collect(),
                env: env
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            };
            self.calls.lock().push(call.clone());
            (self.answer)(&call)
        }
    }

    fn ok(stdout: &str) -> std::io::Result<BwOutput> {
        Ok(BwOutput {
            success: true,
            stdout: Zeroizing::new(stdout.to_string()),
            stderr: String::new(),
        })
    }

    fn failed(stderr: &str) -> std::io::Result<BwOutput> {
        Ok(BwOutput {
            success: false,
            stdout: Zeroizing::new(String::new()),
            stderr: stderr.to_string(),
        })
    }

    fn provider(
        answer: impl Fn(&Call) -> std::io::Result<BwOutput> + Send + Sync + 'static,
    ) -> (Bitwarden, Arc<Mutex<Vec<Call>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let fake = FakeBw {
            calls: calls.clone(),
            answer: Box::new(answer),
        };
        (Bitwarden::with_runner(Box::new(fake)), calls)
    }

    fn env_of<'a>(call: &'a Call, key: &str) -> Option<&'a str> {
        call.env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    const ITEM_ID: &str = "0e9a1c2e-1111-4222-8333-444455556666";

    #[test]
    fn a_missing_bw_is_reported_as_not_installed() {
        let (bw, _) = provider(|_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no such file",
            ))
        });
        assert_eq!(bw.status().state, ProviderState::NotInstalled);
        assert!(matches!(bw.search("x"), Err(Error::Provider { .. })));
    }

    #[test]
    fn status_reads_the_three_states_and_the_account() {
        for (said, state) in [
            ("unlocked", ProviderState::Ready),
            ("locked", ProviderState::Locked),
            ("unauthenticated", ProviderState::SignedOut),
        ] {
            let (bw, calls) = provider(move |_| {
                ok(&format!(
                    r#"{{"serverUrl":null,"userEmail":"me@example.com","status":"{said}"}}"#
                ))
            });
            let status = bw.status();
            assert_eq!(status.state, state, "{said}");
            assert_eq!(status.account.as_deref(), Some("me@example.com"));
            assert_eq!(calls.lock()[0].args, ["status", "--nointeraction"]);
        }
    }

    #[test]
    fn a_warning_before_the_json_does_not_break_status() {
        let (bw, _) = provider(|_| ok("A new version is available.\n{\"status\":\"locked\"}"));
        assert_eq!(bw.status().state, ProviderState::Locked);
    }

    #[test]
    fn unlock_passes_the_password_by_environment_and_keeps_the_session_key() {
        let (bw, calls) = provider(|call| match call.args[0].as_str() {
            "unlock" => ok("session-key-123\n"),
            "sync" => ok("Syncing complete."),
            "list" => ok("[]"),
            other => panic!("unexpected bw {other}"),
        });
        bw.unlock("correct horse").unwrap();
        bw.search("front desk").unwrap();

        let calls = calls.lock();
        let unlock = &calls[0];
        assert_eq!(
            unlock.args,
            [
                "unlock",
                "--raw",
                "--passwordenv",
                PASSWORD_ENV,
                "--nointeraction"
            ]
        );
        assert_eq!(env_of(unlock, PASSWORD_ENV), Some("correct horse"));
        assert!(
            !unlock.args.iter().any(|a| a.contains("correct horse")),
            "the master password must never be an argument"
        );
        // Everything after the unlock carries the key, in the environment.
        for later in &calls[1..] {
            assert_eq!(env_of(later, SESSION_ENV), Some("session-key-123"));
            assert_eq!(env_of(later, PASSWORD_ENV), None);
            assert!(!later.args.iter().any(|a| a.contains("session-key-123")));
        }
        assert_eq!(calls[2].args[..3], ["list", "items", "--search=front desk"]);
    }

    /// The reason `json_from` exists, for the one answer that is not JSON.
    #[test]
    fn a_notice_before_the_session_key_is_not_part_of_the_key() {
        let (bw, calls) = provider(|call| match call.args[0].as_str() {
            "unlock" => ok("A new version is available.\nsession-key-123\n"),
            "sync" => ok(""),
            _ => ok("[]"),
        });
        bw.unlock("pw").unwrap();
        bw.search("x").unwrap();
        assert_eq!(
            env_of(calls.lock().last().unwrap(), SESSION_ENV),
            Some("session-key-123")
        );
    }

    /// A `bw` that never answers is killed, and what it had printed is not
    /// handed on.
    #[test]
    fn a_child_that_does_not_finish_is_killed_at_the_limit() {
        let mut command = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "echo started & ping -n 30 127.0.0.1 > NUL"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "echo started; sleep 30"]);
            c
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let began = Instant::now();
        let err = run_bounded(command, Duration::from_millis(400)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "the child was waited for instead of killed"
        );
    }

    /// The ordinary case still returns everything the child printed.
    #[test]
    fn a_child_that_finishes_returns_its_output_and_status() {
        let mut command = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "echo out & echo err 1>&2 & exit /B 3"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "echo out; echo err 1>&2; exit 3"]);
            c
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (status, stdout, stderr) = run_bounded(command, Duration::from_secs(20)).unwrap();
        assert_eq!(status.code(), Some(3));
        assert!(String::from_utf8_lossy(&stdout).contains("out"));
        assert!(String::from_utf8_lossy(&stderr).contains("err"));
    }

    /// `bw` from npm or Homebrew is a `#!/usr/bin/env node` script, so the
    /// directory it was found in has to be on the child's `PATH`, ahead of
    /// what an app opened from the Dock inherits.
    #[test]
    fn the_child_can_find_what_bw_was_found_beside() {
        let dirs = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
        let inherited = std::env::join_paths(dirs(&["/usr/bin", "/bin", "", "/usr/bin"])).unwrap();
        assert_eq!(
            child_dirs(
                Some(&inherited),
                Some(Path::new("/opt/homebrew/bin")),
                &["/usr/local/bin", "/usr/bin"],
            ),
            dirs(&["/opt/homebrew/bin", "/usr/bin", "/bin", "/usr/local/bin"])
        );
        // With nothing inherited and `bw` named without a directory, what
        // is left is the usual places.
        assert_eq!(
            child_dirs(None, Some(Path::new("")), &["/usr/bin"]),
            dirs(&["/usr/bin"])
        );
        // Windows hands a child the user's whole PATH; nothing is repaired.
        assert_eq!(
            child_path(Some(&inherited), Some(Path::new("/opt/homebrew/bin"))).is_none(),
            cfg!(windows)
        );
    }

    #[test]
    fn sync_gets_less_time_than_a_local_read() {
        assert!(timeout_for(&["sync"]) < timeout_for(&["get", "item", ITEM_ID]));
        assert!(timeout_for(&[]) >= Duration::from_secs(30));
    }

    #[test]
    fn a_wrong_master_password_says_so_and_keeps_nothing() {
        let (bw, calls) = provider(|call| match call.args[0].as_str() {
            "unlock" => failed("Invalid master password."),
            _ => ok("[]"),
        });
        let err = bw.unlock("nope").unwrap_err().to_string();
        assert!(err.contains("not accepted"), "{err}");
        bw.search("x").unwrap();
        assert_eq!(env_of(&calls.lock()[1], SESSION_ENV), None);
    }

    /// Since the CLI moved its crypto into the Rust SDK (2026.x), a wrong
    /// master password no longer says "Invalid master password": the SDK
    /// logs a failed decryption, and the error that follows says the same.
    /// The stderr below is bw 2026.10.1's, word for word.
    #[test]
    fn a_wrong_master_password_through_the_sdk_says_so() {
        let (bw, _) = provider(|_| {
            failed(
                "ERROR bitwarden_crypto::keys::master_key: error=The decryption operation failed\n\
                 \n\
                 ERROR bitwarden_core::client::internal: error=Cryptography error, The decryption operation failed\n\
                 \n\
                 ERROR bitwarden_core::key_management::crypto: error=Cryptography error, The decryption operation failed\n\
                 \n\
                 Cryptography error, The decryption operation failed\n",
            )
        });
        let err = bw.unlock("nope").unwrap_err().to_string();
        assert!(err.contains("not accepted"), "{err}");
    }

    /// An empty password is not sent: `bw` reads an empty `--passwordenv` as
    /// unset and answers with its own wording about environment variables.
    #[test]
    fn an_empty_master_password_runs_nothing() {
        let (bw, calls) = provider(|call| panic!("ran bw {:?}", call.args));
        let err = bw.unlock("").unwrap_err().to_string();
        assert!(err.contains("master password"), "{err}");
        assert!(calls.lock().is_empty());
    }

    /// What is shown for a failure nobody has a sentence for is `bw`'s own
    /// message, not a log line the SDK printed before it.
    #[test]
    fn an_unknown_failure_shows_the_message_not_the_sdk_log_line() {
        let (bw, _) = provider(|_| {
            failed(
                "ERROR bitwarden_core::client: error=something internal\n\
                 Your session has expired.\n",
            )
        });
        let err = bw.unlock("pw").unwrap_err().to_string();
        assert!(err.contains("Your session has expired."), "{err}");
        assert!(!err.contains("bitwarden_core"), "{err}");
    }

    #[test]
    fn first_line_skips_log_lines_unless_there_is_nothing_else() {
        assert_eq!(
            first_line("WARN bitwarden_x::y: z\n  \nthe message\n"),
            Some("the message")
        );
        assert_eq!(
            first_line("ERROR bitwarden_x::y: only this"),
            Some("ERROR bitwarden_x::y: only this")
        );
        assert_eq!(
            first_line("ERROR: not a log line"),
            Some("ERROR: not a log line")
        );
        assert_eq!(first_line("  \n"), None);
    }

    #[test]
    fn locking_forgets_the_session_key() {
        let (bw, calls) = provider(|call| match call.args[0].as_str() {
            "unlock" => ok("key"),
            "sync" => ok(""),
            _ => ok("[]"),
        });
        bw.unlock("pw").unwrap();
        bw.lock();
        bw.search("x").unwrap();
        let calls = calls.lock();
        assert_eq!(env_of(calls.last().unwrap(), SESSION_ENV), None);
    }

    #[test]
    fn search_lists_logins_only_and_never_a_password() {
        let (bw, _) = provider(|_| {
            ok(r#"[
                {"id":"a","name":"Front desk","type":1,
                 "login":{"username":"CORP\\reception","password":"hunter2",
                          "uris":[{"match":null,"uri":"rdp://srv:3390"},
                                  {"match":3,"uri":"androidapp://com.example.desk"},
                                  {"uri":""},
                                  {"uri":null},
                                  {"match":0,"uri":"https://Portal.example.com/login"},
                                  {"uri":"rdp://srv:3390"}]}},
                {"id":"b","name":"A note","type":2,"notes":"hunter2"},
                {"id":"c","name":"","type":1,"login":{"username":""}}
            ]"#)
        });
        let found = bw.search(" desk ").unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "a");
        assert_eq!(found[0].name, "Front desk");
        assert_eq!(found[0].username.as_deref(), Some(r"CORP\reception"));
        assert_eq!(
            found[0].targets,
            [
                VaultTarget {
                    scheme: Some("rdp".into()),
                    address: "srv".into(),
                    port: Some(3390),
                },
                VaultTarget {
                    scheme: Some("https".into()),
                    address: "Portal.example.com".into(),
                    port: None,
                },
            ],
            "app ids and blank URIs are no target, and a repeat is listed once"
        );
        assert!(!found[0].matches_host, "ranking is the caller's");
        assert_eq!(found[1].name, "(no name)");
        assert_eq!(found[1].username, None);
        assert!(found[1].targets.is_empty());
        let sent = serde_json::to_string(&found).unwrap();
        assert!(!sent.contains("hunter2"), "a password reached the picker");
        assert!(
            !sent.contains("\"password\""),
            "no password field reached the picker: {sent}"
        );
    }

    #[test]
    fn search_caps_uris_per_item() {
        let uris: Vec<String> = (1..=15)
            .map(|n| format!(r#"{{"uri":"host{n}.example"}}"#))
            .collect();
        let reply = format!(
            r#"[{{"id":"a","name":"Many","type":1,"login":{{"uris":[{}]}}}}]"#,
            uris.join(",")
        );
        let (bw, _) = provider(move |_| ok(&reply));
        let found = bw.search("many").unwrap();
        let addresses: Vec<&str> = found[0]
            .targets
            .iter()
            .map(|t| t.address.as_str())
            .collect();
        assert_eq!(addresses.len(), MAX_TARGETS);
        assert_eq!(addresses[0], "host1.example");
        assert_eq!(addresses[9], "host10.example", "the item's own order");
    }

    /// The cut to 50 happens after ranking, in the command, so the provider
    /// hands back every login it found.
    #[test]
    fn search_no_longer_truncates_before_ranking() {
        let items: Vec<String> = (0..80)
            .map(|n| format!(r#"{{"id":"i{n}","name":"Item {n}","type":1,"login":{{}}}}"#))
            .collect();
        let reply = format!("[{}]", items.join(","));
        let (bw, _) = provider(move |_| ok(&reply));
        assert_eq!(bw.search("item").unwrap().len(), 80);
    }

    /// Text that looks like an option is still the text searched for.
    #[test]
    fn a_search_for_text_that_looks_like_an_option_is_one_argument() {
        let (bw, calls) = provider(|_| ok("[]"));
        bw.search("--session").unwrap();
        bw.search("-x front").unwrap();
        let calls = calls.lock();
        assert_eq!(
            calls[0].args,
            ["list", "items", "--search=--session", "--nointeraction"]
        );
        assert_eq!(
            calls[1].args,
            ["list", "items", "--search=-x front", "--nointeraction"]
        );
    }

    #[test]
    fn an_empty_query_runs_nothing() {
        let (bw, calls) = provider(|_| panic!("bw must not be run"));
        assert!(bw.search("   ").unwrap().is_empty());
        assert!(calls.lock().is_empty());
    }

    /// A child that behaves on demand, for the paths `wait_or_kill` must end
    /// in a kill.
    struct FakeChild {
        answers: Vec<std::io::Result<Option<std::process::ExitStatus>>>,
        killed: usize,
    }

    impl Waitable for FakeChild {
        fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
            if self.answers.is_empty() {
                Ok(None)
            } else {
                self.answers.remove(0)
            }
        }
        fn kill_tree(&mut self) {
            self.killed += 1;
        }
    }

    /// An error from `try_wait` must not return before the child is killed:
    /// that would leave the `bw` process tree running, with the vault open.
    #[test]
    fn an_error_while_waiting_kills_the_child_before_it_is_returned() {
        let mut child = FakeChild {
            answers: vec![Ok(None), Err(std::io::Error::other("the handle went bad"))],
            killed: 0,
        };
        let err = wait_or_kill(&mut child, Duration::from_secs(30)).unwrap_err();
        assert_eq!(err.to_string(), "the handle went bad");
        assert_eq!(child.killed, 1);
    }

    #[test]
    fn running_out_of_time_kills_the_child() {
        let mut child = FakeChild {
            answers: Vec::new(),
            killed: 0,
        };
        let err = wait_or_kill(&mut child, Duration::from_millis(60)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(child.killed, 1);
    }

    #[test]
    fn a_child_that_exits_is_not_killed() {
        let mut child = FakeChild {
            answers: vec![Ok(None), Ok(Some(std::process::ExitStatus::default()))],
            killed: 0,
        };
        let status = wait_or_kill(&mut child, Duration::from_secs(30)).unwrap();
        assert!(status.success());
        assert_eq!(child.killed, 0);
    }

    /// A provider whose fake `bw` can reach the provider itself, so that an
    /// answer can play out what happens while the call is running.
    fn provider_seen_by_its_bw(
        answer: impl Fn(&Bitwarden, &Call) -> std::io::Result<BwOutput> + Send + Sync + 'static,
    ) -> Arc<Bitwarden> {
        let slot: Arc<std::sync::OnceLock<std::sync::Weak<Bitwarden>>> = Arc::default();
        let seen = slot.clone();
        let (bw, _) = provider(move |call| {
            let bw = seen.get().and_then(std::sync::Weak::upgrade).expect("set");
            answer(&bw, call)
        });
        let bw = Arc::new(bw);
        assert!(slot.set(Arc::downgrade(&bw)).is_ok(), "set once");
        bw
    }

    /// End to end through `status`: the provider list can ask `bw status`
    /// with no key while the unlock dialog stores one. The "locked" answer
    /// that comes back must not wipe that key, or the vault would lock again
    /// straight after the person unlocked it.
    #[test]
    fn a_status_that_ran_before_an_unlock_does_not_undo_it() {
        let bw = provider_seen_by_its_bw(|bw, call| {
            assert_eq!(call.args[0], "status");
            assert_eq!(env_of(call, SESSION_ENV), None, "this one ran with no key");
            // The unlock finishes while this call is still running.
            *bw.session.lock() = Some(Zeroizing::new("fresh".to_string()));
            ok(r#"{"status":"locked"}"#)
        });
        assert_eq!(bw.status().state, ProviderState::Locked);
        assert_eq!(
            bw.session_key().as_deref().map(String::as_str),
            Some("fresh"),
            "the key the unlock stored was wiped by an older answer"
        );
    }

    /// The same, through a search that found the vault locked.
    #[test]
    fn a_search_that_ran_before_an_unlock_does_not_undo_it() {
        let bw = provider_seen_by_its_bw(|bw, _| {
            *bw.session.lock() = Some(Zeroizing::new("fresh".to_string()));
            failed("Vault is locked.")
        });
        assert!(matches!(
            bw.search("front desk"),
            Err(Error::ProviderLocked { .. })
        ));
        assert_eq!(
            bw.session_key().as_deref().map(String::as_str),
            Some("fresh")
        );
    }

    /// And the reason `forget` exists at all is still served: a key that ran
    /// and was told the vault is locked is dead, and is dropped.
    #[test]
    fn a_status_that_ran_with_a_dead_key_drops_it() {
        let bw = provider_seen_by_its_bw(|_, call| {
            assert_eq!(env_of(call, SESSION_ENV), Some("stale"));
            ok(r#"{"status":"locked"}"#)
        });
        *bw.session.lock() = Some(Zeroizing::new("stale".to_string()));
        assert_eq!(bw.status().state, ProviderState::Locked);
        assert!(bw.session_key().is_none());
    }

    /// A call that ran without a key and found the vault locked must not
    /// forget a key an unlock stored while it was running.
    #[test]
    fn a_locked_answer_only_forgets_the_key_it_ran_with() {
        let (bw, _) = provider(|_| failed("Vault is locked."));
        // The search ran before the unlock finished, with no key...
        let used = bw.session_key();
        // ...and the unlock stored one in the meantime.
        *bw.session.lock() = Some(Zeroizing::new("fresh".to_string()));
        let out = failed("Vault is locked.").unwrap();
        assert!(matches!(
            bw.failure(&out, used.as_ref()),
            Error::ProviderLocked { .. }
        ));
        assert_eq!(
            bw.session_key().as_deref().map(String::as_str),
            Some("fresh")
        );
        // The key that did run and was refused is forgotten.
        let used = bw.session_key();
        bw.failure(&out, used.as_ref());
        assert!(bw.session_key().is_none());
    }

    #[test]
    fn a_locked_vault_is_its_own_error_and_drops_the_dead_key() {
        let (bw, calls) = provider(|call| match call.args[0].as_str() {
            "unlock" => ok("key"),
            "sync" => ok(""),
            _ => failed("Vault is locked."),
        });
        bw.unlock("pw").unwrap();
        assert!(matches!(
            bw.login(ITEM_ID),
            Err(Error::ProviderLocked { provider }) if provider == "Bitwarden"
        ));
        assert!(matches!(bw.search("x"), Err(Error::ProviderLocked { .. })));
        assert_eq!(env_of(calls.lock().last().unwrap(), SESSION_ENV), None);
    }

    #[test]
    fn a_signed_out_cli_says_what_to_run() {
        let (bw, _) = provider(|_| failed("You are not logged in."));
        let err = bw.search("x").unwrap_err().to_string();
        assert!(err.contains("bw login"), "{err}");
    }

    #[test]
    fn login_fetches_the_user_name_and_password_of_one_item() {
        let (bw, calls) = provider(|_| {
            ok(r#"{"id":"x","type":1,"name":"Front desk",
                   "login":{"username":"reception","password":"hunter2","totp":null}}"#)
        });
        let login = bw.login(ITEM_ID).unwrap();
        assert_eq!(login.username.as_deref(), Some("reception"));
        assert_eq!(login.password.as_deref(), Some("hunter2"));
        assert_eq!(
            calls.lock()[0].args,
            ["get", "item", ITEM_ID, "--nointeraction"]
        );
    }

    #[test]
    fn an_item_that_is_gone_or_is_not_a_login_is_explained() {
        let (gone, _) = provider(|_| failed("Not found."));
        let err = gone.login(ITEM_ID).unwrap_err().to_string();
        assert_eq!(
            err,
            "Bitwarden: the linked item is no longer in the vault; choose it again in the saved credential"
        );

        let (note, _) = provider(|_| ok(r#"{"id":"x","type":2,"name":"A note"}"#));
        let err = note.login(ITEM_ID).unwrap_err().to_string();
        assert!(err.contains("not a login"), "{err}");
    }

    #[test]
    fn an_item_id_that_is_not_an_id_never_reaches_bw() {
        let (bw, calls) = provider(|_| panic!("bw must not be run"));
        for bad in [
            "",
            "--session",
            "a b",
            "x;rm",
            "a/b",
            &"a".repeat(65),
            // A word is a name search to `bw`, not an id.
            "github",
            // The spellings the UUID parser takes and `bw` does not.
            "0e9a1c2e111142228333444455556666",
            "{0e9a1c2e-1111-4222-8333-444455556666}",
            "urn:uuid:0e9a1c2e-1111-4222-8333-444455556666",
        ] {
            assert!(bw.login(bad).is_err(), "{bad:?} was accepted");
        }
        assert!(calls.lock().is_empty());
    }
}

/// Against the real `bw` on this computer, not the fake the tests above use.
///
/// Ignored by default: CI has no `bw`, and these start real processes. Run:
///
/// ```sh
/// cargo test -p vnc-store --lib live_bw -- --ignored --nocapture --test-threads=1
/// ```
///
/// Signed out, they check what DeskVNC makes of the CLI's real answers, that
/// text typed into the search box reaches `bw` as data and nothing else, and
/// (on Windows, through a stand-in shaped like npm's `bw.cmd`) that a `bw`
/// that runs out of time is killed with the `node` it started.
///
/// Signed in and unlocked, set `DESKVNC_BW_TEST_QUERY` to part of an item's
/// name and one more test fetches that item. For the vault to be unlocked
/// either export a `BW_SESSION` from `bw unlock` in your own terminal, or set
/// `DESKVNC_BW_MASTER` there (PowerShell: `$env:DESKVNC_BW_MASTER =
/// Read-Host -MaskInput`) to have the test go through DeskVNC's own unlock.
/// Nothing a vault item holds is ever printed: only whether it was there.
#[cfg(test)]
mod live {
    use super::*;

    /// The real provider, or `None` (and the reason) when there is no `bw`.
    fn real() -> Option<Bitwarden> {
        match find_bw() {
            Some(path) => {
                eprintln!("using {}", path.display());
                Some(Bitwarden::new())
            }
            None => {
                eprintln!("skipping: no bw on this computer");
                None
            }
        }
    }

    fn bw_command(args: &[&str]) -> Command {
        let mut command = Command::new(find_bw().expect("bw"));
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        command
    }

    /// `bw status`, run here without DeskVNC's runner, for comparison.
    fn cli_status() -> String {
        let out = bw_command(&["status", "--nointeraction"])
            .output()
            .expect("bw status runs");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let reply: StatusReply =
            serde_json::from_str(json_from(&text, '{')).expect("bw status is JSON");
        reply.status
    }

    #[test]
    #[ignore = "runs the real bw CLI"]
    fn live_bw_state_is_the_one_the_cli_reports() {
        let Some(bw) = real() else { return };
        let status = bw.status();
        let cli = cli_status();
        eprintln!(
            "bw says {cli:?}; DeskVNC shows {:?} ({:?})",
            status.state, status.detail
        );
        let expected = match cli.as_str() {
            "unauthenticated" => ProviderState::SignedOut,
            "locked" => ProviderState::Locked,
            "unlocked" => ProviderState::Ready,
            other => panic!("bw reported a status this build does not know: {other:?}"),
        };
        assert_eq!(status.state, expected);
        if expected == ProviderState::SignedOut {
            assert!(
                status
                    .detail
                    .as_deref()
                    .is_some_and(|d| d.contains("bw login")),
                "a signed-out CLI must say what to run"
            );
        }
    }

    /// The sentences DeskVNC shows are chosen by reading `bw`'s own words on
    /// stderr. These are the real words, not the ones the fake prints.
    #[test]
    #[ignore = "runs the real bw CLI"]
    fn live_bw_signed_out_answers_are_recognised() {
        let Some(bw) = real() else { return };
        if bw.status().state != ProviderState::SignedOut {
            eprintln!("skipping: bw is signed in, and this is about being signed out");
            return;
        }
        let search = bw.search("deskvnc live test").unwrap_err().to_string();
        eprintln!("search: {search}");
        assert!(search.contains("bw login"), "{search}");

        let login = bw
            .login("0e9a1c2e-1111-4222-8333-444455556666")
            .unwrap_err()
            .to_string();
        eprintln!("login: {login}");
        assert!(login.contains("bw login"), "{login}");

        // Not a real password: nobody is signed in for it to be checked
        // against, which is the answer under test.
        let unlock = bw
            .unlock("not-a-real-master-password")
            .unwrap_err()
            .to_string();
        eprintln!("unlock: {unlock}");
        assert!(unlock.contains("bw login"), "{unlock}");
        assert!(bw.session_key().is_none());
    }

    /// Text typed into the vault search box goes to `bw` as an argument. On
    /// Windows `bw` is usually `bw.cmd`, which runs through `cmd.exe`, where
    /// `&`, `|` and `%` mean something. Whatever `bw` answers, none of these
    /// may run anything.
    #[test]
    #[ignore = "runs the real bw CLI"]
    fn live_bw_search_text_reaches_bw_as_data() {
        let Some(bw) = real() else { return };
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran.txt");
        let m = marker.display().to_string();
        let hostile = [
            format!("x & echo ran > \"{m}\""),
            format!("x | echo ran > \"{m}\""),
            format!("x\" & echo ran > \"{m}\" & \""),
            format!("x ^& echo ran > \"{m}\""),
            "%PATH%".to_string(),
            "!PATH!".to_string(),
            "--session".to_string(),
            "front desk (100%)".to_string(),
        ];
        for query in &hostile {
            let outcome = match bw.search(query) {
                Ok(items) => format!("ok, {} items", items.len()),
                Err(e) => format!("refused: {e}"),
            };
            eprintln!("{query:?} -> {outcome}");
            assert!(!marker.exists(), "{query:?} ran a command");
        }
    }

    /// What the search text looks like by the time `bw` reads it.
    ///
    /// Signed out, `bw` refuses before it reads the search text, so the
    /// hostile-text test above shows that nothing ran but not that the text
    /// arrived as typed: a `%PATH%` expanded on the way would pass it. This
    /// runs a stand-in built exactly like npm's `bw.cmd` (the same `%*`
    /// handed on through `cmd.exe`) whose `node` writes down the arguments
    /// it was given.
    #[cfg(windows)]
    #[test]
    #[ignore = "runs node through a bw.cmd-shaped wrapper"]
    fn live_bw_search_text_arrives_as_typed_through_a_bw_cmd() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("argv.json");
        std::fs::write(
            dir.path().join("argv.js"),
            "require('fs').writeFileSync(process.env.DESKVNC_ARGV, \
             JSON.stringify(process.argv.slice(2))); console.log('[]');",
        )
        .unwrap();
        // The last line of npm's bw.cmd, with argv.js in place of bw.js.
        std::fs::write(
            dir.path().join("bw.cmd"),
            "@ECHO off\r\nSETLOCAL\r\nSET \"_prog=node\"\r\nendLocal & \"%_prog%\" \"%~dp0argv.js\" %*\r\n",
        )
        .unwrap();
        std::env::set_var("DESKVNC_ARGV", &record);
        let bw = Bitwarden::with_runner(Box::new(BwCli {
            program: Some(dir.path().join("bw.cmd")),
        }));
        let typed = [
            "x & echo ran",
            "x | more",
            "say \"hi\" & echo ran",
            "x ^& y",
            "%PATH%",
            "!PATH!",
            "--session",
            "front desk (100%)",
            "trailing\\",
        ];
        let mut wrong = Vec::new();
        for query in typed {
            let _ = std::fs::remove_file(&record);
            let outcome = bw.search(query);
            let got: Vec<String> = std::fs::read_to_string(&record)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
            let expected = format!("--search={query}");
            let arrived = got.get(2).cloned();
            eprintln!(
                "{query:?}: {:?} -> {arrived:?}",
                outcome.as_ref().map(|v| v.len())
            );
            if arrived.as_deref() != Some(expected.as_str()) {
                wrong.push((query, arrived));
            }
        }
        std::env::remove_var("DESKVNC_ARGV");
        assert!(wrong.is_empty(), "changed on the way to bw: {wrong:?}");
    }

    /// A stand-in built like npm's `bw.cmd` (`cmd.exe` handing `%*` to
    /// `node`), whose `node` writes its own PID to `pid.txt` and then waits a
    /// minute. It cannot finish early, so a `node` that is gone was killed;
    /// and the test watches that one PID, never anybody else's `bw`.
    #[cfg(windows)]
    fn sleeping_bw_cmd(dir: &Path) -> (PathBuf, PathBuf) {
        let pid_file = dir.join("pid.txt");
        std::fs::write(
            dir.join("sleep.js"),
            "require('fs').writeFileSync(process.argv[2], String(process.pid)); \
             setTimeout(() => {}, 60000);",
        )
        .unwrap();
        std::fs::write(
            dir.join("bw.cmd"),
            "@ECHO off\r\nSETLOCAL\r\nSET \"_prog=node\"\r\nendLocal & \"%_prog%\" \"%~dp0sleep.js\" %*\r\n",
        )
        .unwrap();
        (dir.join("bw.cmd"), pid_file)
    }

    #[cfg(windows)]
    fn sleeping_command(program: &Path, pid_file: &Path) -> Command {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new(program);
        command
            .arg(pid_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x0800_0000);
        command
    }

    /// The PID the stand-in's `node` wrote, once it has.
    #[cfg(windows)]
    fn node_pid(pid_file: &Path) -> Option<u32> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(pid) = std::fs::read_to_string(pid_file)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return Some(pid);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Whether `pid` is still running, after giving a killed one a moment.
    #[cfg(windows)]
    fn still_running(pid: u32) -> bool {
        let alive = || {
            Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
                .output()
                .map(|out| String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\"")))
                .unwrap_or(false)
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        while alive() {
            if Instant::now() >= deadline {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// A `bw` that runs out of time is killed with the `node` it started.
    ///
    /// Windows only, because that is where `bw` is two processes: npm's
    /// `bw.cmd` is `cmd.exe` starting `node`, and killing the first leaves the
    /// second running with the vault open. Elsewhere `bw` is one process
    /// (a `node` script with a shebang, or a single binary), which a plain
    /// kill stops.
    #[cfg(windows)]
    #[test]
    #[ignore = "starts node through a bw.cmd-shaped wrapper"]
    fn live_bw_a_timed_out_bw_takes_its_node_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let (program, pid_file) = sleeping_bw_cmd(dir.path());

        // The positive control: a plain kill of the wrapper, as before the
        // fix, leaves `node` running. If it does not, this machine cannot
        // show the difference and the check below would prove nothing.
        let mut child = sleeping_command(&program, &pid_file).spawn().unwrap();
        let orphan = node_pid(&pid_file).expect("the stand-in's node started");
        let _ = child.kill();
        let _ = child.wait();
        let orphaned = still_running(orphan);
        let _ = Command::new("taskkill")
            .args(["/PID", &orphan.to_string(), "/F"])
            .output();
        eprintln!("a plain kill of the wrapper left its node running: {orphaned}");
        assert!(
            orphaned,
            "a plain kill stopped node too, so this machine cannot tell the two apart"
        );

        // What DeskVNC does: `run_bounded` at its limit.
        std::fs::remove_file(&pid_file).unwrap();
        let err = run_bounded(
            sleeping_command(&program, &pid_file),
            Duration::from_millis(1500),
        )
        .expect_err("the stand-in waits a minute");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        let node = node_pid(&pid_file).expect("node was running when the limit hit");
        let left = still_running(node);
        if left {
            let _ = Command::new("taskkill")
                .args(["/PID", &node.to_string(), "/F"])
                .output();
        }
        assert!(
            !left,
            "run_bounded left the wrapper's node (pid {node}) running"
        );
    }

    /// The real `bw.cmd` with a limit shorter than it takes: it is stopped
    /// and the call says it timed out. Which processes were stopped is the
    /// test above; this is that the real wrapper goes through the same path.
    #[test]
    #[ignore = "runs the real bw CLI"]
    fn live_bw_the_real_bw_is_stopped_at_its_limit() {
        if real().is_none() {
            return;
        }
        let began = Instant::now();
        match run_bounded(
            bw_command(&["status", "--nointeraction"]),
            Duration::from_millis(300),
        ) {
            Err(e) => {
                assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
                eprintln!("stopped after {:?}", began.elapsed());
            }
            Ok(_) => eprintln!("skipping: bw finished in under 0.3 s here"),
        }
    }

    /// Unlocked: a search finds the item named by `DESKVNC_BW_TEST_QUERY` and
    /// fetching it gives a password, of which only its presence is printed.
    ///
    /// Skipped only when that variable is unset. Setting it asks for this
    /// check, so a `bw` that is missing or locked then fails the test: a skip
    /// is reported as "ok", which reads as the vault having been checked.
    #[test]
    #[ignore = "runs the real bw CLI and reads a real vault item"]
    fn live_bw_an_unlocked_vault_gives_a_login() {
        let Ok(query) = std::env::var("DESKVNC_BW_TEST_QUERY") else {
            eprintln!("skipping: set DESKVNC_BW_TEST_QUERY to part of an item's name");
            return;
        };
        let bw = real().expect("DESKVNC_BW_TEST_QUERY is set, so bw must be on PATH");
        if let Ok(master) = std::env::var("DESKVNC_BW_MASTER") {
            bw.unlock(&master)
                .expect("DeskVNC's unlock accepts the master password");
            eprintln!("unlocked through DeskVNC's own unlock");
        }
        let status = bw.status();
        assert!(
            status.state == ProviderState::Ready,
            "bw is {:?} ({:?}); export BW_SESSION or set DESKVNC_BW_MASTER",
            status.state,
            status.detail
        );
        let items = bw.search(&query).expect("search");
        eprintln!("{} login item(s) match", items.len());
        // Nothing matching is a test set up with the wrong name, not a fault
        // in the search, and it is said as that. Searching worked to get here.
        let Some(item) = items.first() else {
            bw.lock();
            panic!(
                "no login item in this vault matches DESKVNC_BW_TEST_QUERY={query:?}; \
                 set it to part of the name of a real login item (as it shows in \
                 Bitwarden's item list) and run again"
            );
        };
        // What the picker is handed, kept to compare with the password
        // fetched below.
        let sent = serde_json::to_string(&items).unwrap();

        let login = bw.login(&item.id).expect("the item is fetched");
        let password = login.password.clone().unwrap_or_default();
        eprintln!(
            "user name present: {}, password present: {}",
            login.username.as_deref().is_some_and(|u| !u.is_empty()),
            !password.is_empty()
        );
        assert!(!password.is_empty());
        assert!(
            !sent.contains(password.as_str()),
            "the item's password reached the search result"
        );
        assert!(!format!("{login:?}").contains(password.as_str()));
        let rdp = login.into_stored(crate::ProtocolKind::Rdp);
        assert!(rdp.rdp_password.is_some());
        bw.lock();
        assert!(bw.session_key().is_none());
    }

    /// Unlocked: `bw list items --search=<address>` finds a login by the
    /// address in one of its URIs, which the before-typing list in the
    /// credential editor relies on. Set `DESKVNC_BW_TEST_ADDRESS` to a host
    /// name that appears in a login item's URI (and not in its name).
    ///
    /// Skipped only when that variable is unset, for the reason the test above
    /// gives.
    #[test]
    #[ignore = "runs the real bw CLI and reads a real vault"]
    fn live_bw_search_finds_an_item_by_its_uri() {
        let Ok(address) = std::env::var("DESKVNC_BW_TEST_ADDRESS") else {
            eprintln!("skipping: set DESKVNC_BW_TEST_ADDRESS to a host in a login's URI");
            return;
        };
        let bw = real().expect("DESKVNC_BW_TEST_ADDRESS is set, so bw must be on PATH");
        if let Ok(master) = std::env::var("DESKVNC_BW_MASTER") {
            bw.unlock(&master)
                .expect("DeskVNC's unlock accepts the master password");
        }
        let status = bw.status();
        assert!(
            status.state == ProviderState::Ready,
            "bw is {:?} ({:?}); export BW_SESSION or set DESKVNC_BW_MASTER",
            status.state,
            status.detail
        );
        let near = super::super::VaultNear {
            address: address.clone(),
            port: None,
        };
        let found =
            super::super::rank_near(bw.search(&address).expect("search"), Some(&near), true);
        eprintln!("{} login item(s) name that host in a URI", found.len());
        bw.lock();
        assert!(
            !found.is_empty(),
            "no login item has a URI naming {address:?}; if one does, bw's search does not \
             match URIs and the editor needs `bw list items --url` instead"
        );
        assert!(found.iter().all(|i| i.matches_host));
    }
}
