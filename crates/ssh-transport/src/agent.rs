//! Where to find an SSH agent.
//!
//! "Sign in with an agent" used to mean one place per platform: whatever
//! `SSH_AUTH_SOCK` named on macOS and Linux, and the OpenSSH pipe or Pageant
//! on Windows. That misses the agent built into the Bitwarden desktop app on
//! exactly the machines where it matters. Bitwarden listens on a socket of
//! its own and never sets `SSH_AUTH_SOCK`; a person is told to export it in
//! their shell profile, and an app opened from the Dock or a desktop menu
//! does not inherit a shell profile.
//!
//! So this module lists every agent worth asking, in order, and the caller
//! tries them in turn:
//!
//! 1. `SSH_AUTH_SOCK`, when it is set. A deliberate choice is always honoured
//!    first. It is not taken as the *only* choice, because launchd on macOS
//!    and the keyring on most Linux desktops set it for everybody.
//! 2. The Bitwarden desktop agent's socket, on macOS and Linux:
//!    `BITWARDEN_SSH_AUTH_SOCK` when DeskVNC's own environment carries it
//!    (Bitwarden binds there instead of the default when it is set), then
//!    `~/.bitwarden-ssh-agent.sock`, then the sandboxed installs: the Mac App
//!    Store container, Flatpak and Snap.
//! 3. On Windows, the OpenSSH pipe and then Pageant. Bitwarden for Windows
//!    serves that same pipe (`\\.\pipe\openssh-ssh-agent`, a constant in its
//!    source with no override), so it is reached exactly when it owns the
//!    pipe, which needs the Windows "OpenSSH Authentication Agent" service to
//!    be disabled. There is nothing Bitwarden specific to look for there.
//!
//! On Android and iOS, which build this crate for the phone app, only
//! `SSH_AUTH_SOCK` is asked.
//!
//! The paths are the ones Bitwarden's help page prints and its
//! `ssh_agent/src/server/listener/unix.rs` computes. The Snap path is in the
//! help page only, which is why it is asked last.
//!
//! Nothing here runs until a connection signs in with an agent. Asking a
//! Bitwarden whose vault was never unlocked for its keys brings its window
//! forward with an unlock prompt, which must not happen because a list of
//! computers was drawn.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use russh::keys::agent::client::{AgentClient, AgentStream};

/// An agent connection, whatever it is carried over.
pub(crate) type AgentConn = AgentClient<Box<dyn AgentStream + Send + Unpin + 'static>>;

/// Connecting is local and instant when an agent is there. The limit exists
/// for a pipe that stays busy, which russh retries without one.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

const BITWARDEN_SOCKET: &str = ".bitwarden-ssh-agent.sock";
const WINDOWS_OPENSSH_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";
/// The variable an agent is named in, and the label of the endpoint it
/// names. On Windows that is the one agent a person chose themselves, the
/// only endpoint there that is not [`AgentEndpoint::well_known`].
const SSH_AUTH_SOCK: &str = "SSH_AUTH_SOCK";

/// The desktop the candidates are computed for. A parameter rather than a
/// `cfg`, so the list for every platform is tested on whichever one runs the
/// tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Desktop {
    MacOs,
    Linux,
    Windows,
    /// Android and iOS, which build this crate for the phone app. There is
    /// no Bitwarden desktop app there and no home directory of the person's
    /// to look in, so only an agent named in `SSH_AUTH_SOCK` is asked.
    Phone,
}

impl Desktop {
    pub(crate) fn current() -> Self {
        if cfg!(windows) {
            Desktop::Windows
        } else if cfg!(any(target_os = "android", target_os = "ios")) {
            Desktop::Phone
        } else if cfg!(target_os = "macos") {
            Desktop::MacOs
        } else {
            Desktop::Linux
        }
    }
}

/// How an endpoint is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Transport {
    /// A unix domain socket.
    Socket(PathBuf),
    /// A Windows named pipe, by its full name.
    Pipe(String),
    /// PuTTY's agent, found through its window.
    Pageant,
}

/// One agent to ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentEndpoint {
    /// What to call it in a log line or an error.
    pub label: String,
    pub transport: Transport,
    /// A place this module went looking on its own rather than one the
    /// person named. Its absence is not worth reporting, and on unix it is
    /// only used when it is a socket the person owns (see [`connect`]).
    pub well_known: bool,
}

impl AgentEndpoint {
    fn named(label: impl Into<String>, transport: Transport) -> Self {
        Self {
            label: label.into(),
            transport,
            well_known: false,
        }
    }

    fn well_known(label: impl Into<String>, transport: Transport) -> Self {
        Self {
            label: label.into(),
            transport,
            well_known: true,
        }
    }
}

/// The environment the candidates depend on, read once.
#[derive(Debug, Clone, Default)]
pub(crate) struct AgentEnv {
    pub ssh_auth_sock: Option<OsString>,
    pub bitwarden_ssh_auth_sock: Option<OsString>,
    pub home: Option<PathBuf>,
}

impl AgentEnv {
    pub(crate) fn from_process() -> Self {
        let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        Self {
            ssh_auth_sock: set(SSH_AUTH_SOCK),
            bitwarden_ssh_auth_sock: set("BITWARDEN_SSH_AUTH_SOCK"),
            home: set("HOME")
                .or_else(|| set("USERPROFILE"))
                .map(PathBuf::from),
        }
    }
}

/// Every agent worth asking on this computer, in the order to ask them.
pub(crate) fn endpoints() -> Vec<AgentEndpoint> {
    candidates(Desktop::current(), &AgentEnv::from_process())
}

/// The list [`endpoints`] returns, for a given desktop and environment.
pub(crate) fn candidates(desktop: Desktop, env: &AgentEnv) -> Vec<AgentEndpoint> {
    let mut out: Vec<AgentEndpoint> = Vec::new();
    let mut push = |endpoint: AgentEndpoint| {
        // The same socket under two names (SSH_AUTH_SOCK exported to
        // Bitwarden's, which is what its help page says to do) is one agent,
        // and asking it twice would offer every key twice.
        if !out.iter().any(|seen| seen.transport == endpoint.transport) {
            out.push(endpoint);
        }
    };

    if desktop == Desktop::Windows {
        // Microsoft's OpenSSH reads SSH_AUTH_SOCK as a pipe name. Anything
        // else in it is a unix path a POSIX layer left behind (Git Bash and
        // MSYS2 set one), which nothing here can open.
        //
        // The name is kept in one spelling. Windows opens a pipe by either
        // slash and in any case, so `//./pipe/openssh-ssh-agent` is the
        // stock pipe, and only one spelling lets the check in `push` see
        // that and keep its keys from being offered twice.
        if let Some(pipe) = env
            .ssh_auth_sock
            .as_ref()
            .and_then(|value| value.to_str())
            .and_then(pipe_name)
        {
            push(AgentEndpoint::named(SSH_AUTH_SOCK, Transport::Pipe(pipe)));
        }
        // Both are places this module looks on its own, as the Bitwarden
        // sockets are elsewhere: an absent one is not reported, and after
        // another agent's keys were refused it gets the short listing limit.
        push(AgentEndpoint::well_known(
            "the OpenSSH agent pipe (Windows OpenSSH, or Bitwarden when its SSH agent is on)",
            Transport::Pipe(WINDOWS_OPENSSH_PIPE.to_string()),
        ));
        push(AgentEndpoint::well_known("Pageant", Transport::Pageant));
        return out;
    }

    if let Some(path) = &env.ssh_auth_sock {
        push(AgentEndpoint::named(
            SSH_AUTH_SOCK,
            Transport::Socket(PathBuf::from(path)),
        ));
    }
    if desktop == Desktop::Phone {
        return out;
    }
    if let Some(path) = &env.bitwarden_ssh_auth_sock {
        push(AgentEndpoint::named(
            "BITWARDEN_SSH_AUTH_SOCK",
            Transport::Socket(PathBuf::from(path)),
        ));
    }
    if let Some(home) = &env.home {
        let mut bitwarden = |label: &str, dir: &Path| {
            push(AgentEndpoint::well_known(
                label,
                Transport::Socket(dir.join(BITWARDEN_SOCKET)),
            ));
        };
        bitwarden("the Bitwarden SSH agent", home);
        match desktop {
            Desktop::MacOs => bitwarden(
                "the Bitwarden SSH agent (App Store)",
                &home.join("Library/Containers/com.bitwarden.desktop/Data"),
            ),
            _ => {
                bitwarden(
                    "the Bitwarden SSH agent (Flatpak)",
                    &home.join(".var/app/com.bitwarden.desktop/data"),
                );
                bitwarden(
                    "the Bitwarden SSH agent (Snap)",
                    &home.join("snap/bitwarden/current"),
                );
            }
        }
    }
    out
}

/// `value` as a pipe name in the one spelling this module compares and
/// dials, or `None` when it does not name a pipe.
fn pipe_name(value: &str) -> Option<String> {
    let value = value.replace('/', "\\").to_ascii_lowercase();
    (value.starts_with(r"\\.\pipe\") && value.len() > r"\\.\pipe\".len()).then_some(value)
}

/// Why an endpoint could not be used.
#[derive(Debug)]
pub(crate) enum Unreachable {
    /// A place this module looked on its own, with nothing there. Normal on
    /// every computer that does not run that agent, so it is not reported.
    Absent,
    /// Worth telling the person: it was named, or it was there and refused.
    Failed(String),
}

/// Connect to one endpoint.
pub(crate) async fn connect(endpoint: &AgentEndpoint) -> Result<AgentConn, Unreachable> {
    match tokio::time::timeout(CONNECT_TIMEOUT, dial(endpoint)).await {
        Ok(result) => result,
        Err(_) => Err(Unreachable::Failed("it did not answer".into())),
    }
}

#[cfg(unix)]
async fn dial(endpoint: &AgentEndpoint) -> Result<AgentConn, Unreachable> {
    let Transport::Socket(path) = &endpoint.transport else {
        return Err(Unreachable::Absent);
    };
    if endpoint.well_known {
        // A fixed path in the home directory is trusted only when it is what
        // Bitwarden creates there: a socket, owned by this person. An agent
        // only ever signs, so what a stranger's socket could learn is which
        // computer is being signed in to, and that is still not theirs to
        // learn.
        match std::fs::metadata(path) {
            Err(_) => return Err(Unreachable::Absent),
            Ok(meta) if !is_own_socket(&meta, path) => {
                return Err(Unreachable::Failed(
                    "something other than your own socket is at that path".into(),
                ));
            }
            Ok(_) => {}
        }
    }
    match AgentClient::connect_uds(path).await {
        Ok(client) => Ok(client.dynamic()),
        // Bitwarden removes a stale socket file when it starts, not when it
        // stops, so a file with nobody behind it is what a closed Bitwarden
        // (or one with its agent switched off) looks like.
        Err(_) if endpoint.well_known => Err(Unreachable::Absent),
        Err(e) => Err(Unreachable::Failed(e.to_string())),
    }
}

/// A socket, owned by whoever owns the directory it is in. The directory is
/// the person's home (or a folder Bitwarden's sandbox made inside it), so
/// this is "owned by the same user" without asking the system who that is,
/// which this crate has no safe call for.
#[cfg(unix)]
fn is_own_socket(meta: &std::fs::Metadata, path: &Path) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    if !meta.file_type().is_socket() {
        return false;
    }
    path.parent()
        .and_then(|dir| std::fs::metadata(dir).ok())
        .is_some_and(|dir| dir.uid() == meta.uid())
}

#[cfg(windows)]
async fn dial(endpoint: &AgentEndpoint) -> Result<AgentConn, Unreachable> {
    match &endpoint.transport {
        Transport::Pipe(name) => match AgentClient::connect_named_pipe(name).await {
            Ok(client) => Ok(client.dynamic()),
            // No pipe of that name is every computer where neither Windows'
            // own agent nor Bitwarden's is running. Normal, so it is said
            // only of a pipe the person named. Keeping the stock pipe quiet
            // is also what lets the caller say "there is no agent here" when
            // nothing at all was found.
            Err(e) if pipe_is_missing(&e) && endpoint.well_known => Err(Unreachable::Absent),
            Err(e) => Err(Unreachable::Failed(e.to_string())),
        },
        // `connect_pageant` became fallible in russh 0.62; it used to return
        // the client directly.
        Transport::Pageant => AgentClient::connect_pageant()
            .await
            .map(|client| client.dynamic())
            .map_err(|e| Unreachable::Failed(e.to_string())),
        Transport::Socket(_) => Err(Unreachable::Absent),
    }
}

/// Whether opening a pipe failed because there is no pipe of that name.
#[cfg(windows)]
fn pipe_is_missing(e: &russh::keys::Error) -> bool {
    matches!(e, russh::keys::Error::IO(io) if io.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(sock: Option<&str>, bitwarden: Option<&str>, home: Option<&str>) -> AgentEnv {
        AgentEnv {
            ssh_auth_sock: sock.map(OsString::from),
            bitwarden_ssh_auth_sock: bitwarden.map(OsString::from),
            home: home.map(PathBuf::from),
        }
    }

    fn sockets(list: &[AgentEndpoint]) -> Vec<PathBuf> {
        list.iter()
            .map(|endpoint| match &endpoint.transport {
                Transport::Socket(path) => path.clone(),
                other => panic!("expected a socket, got {other:?}"),
            })
            .collect()
    }

    /// The case this module exists for: an app opened from the Dock has no
    /// `SSH_AUTH_SOCK` from a shell profile, and Bitwarden is still found.
    #[test]
    fn a_mac_with_no_ssh_auth_sock_still_finds_bitwarden() {
        let list = candidates(Desktop::MacOs, &env(None, None, Some("/Users/ana")));
        assert_eq!(
            sockets(&list),
            [
                PathBuf::from("/Users/ana/.bitwarden-ssh-agent.sock"),
                PathBuf::from(
                    "/Users/ana/Library/Containers/com.bitwarden.desktop/Data/.bitwarden-ssh-agent.sock"
                ),
            ]
        );
        assert!(list.iter().all(|endpoint| endpoint.well_known));
    }

    /// The paths Bitwarden's help page prints for Linux, native first and the
    /// one that is in the documentation only last.
    #[test]
    fn linux_looks_in_the_native_flatpak_and_snap_places_in_that_order() {
        let list = candidates(Desktop::Linux, &env(None, None, Some("/home/ana")));
        assert_eq!(
            sockets(&list),
            [
                PathBuf::from("/home/ana/.bitwarden-ssh-agent.sock"),
                PathBuf::from(
                    "/home/ana/.var/app/com.bitwarden.desktop/data/.bitwarden-ssh-agent.sock"
                ),
                PathBuf::from("/home/ana/snap/bitwarden/current/.bitwarden-ssh-agent.sock"),
            ]
        );
    }

    /// An agent somebody chose is asked before any this module went looking
    /// for, and a custom Bitwarden path before the default ones.
    #[test]
    fn a_chosen_agent_comes_first_and_bitwarden_after_it() {
        let list = candidates(
            Desktop::Linux,
            &env(
                Some("/run/user/1000/keyring/ssh"),
                Some("/run/user/1000/bw.sock"),
                Some("/home/ana"),
            ),
        );
        assert_eq!(list[0].label, "SSH_AUTH_SOCK");
        assert!(!list[0].well_known);
        assert_eq!(list[1].label, "BITWARDEN_SSH_AUTH_SOCK");
        assert!(!list[1].well_known);
        assert_eq!(
            sockets(&list)[..3],
            [
                PathBuf::from("/run/user/1000/keyring/ssh"),
                PathBuf::from("/run/user/1000/bw.sock"),
                PathBuf::from("/home/ana/.bitwarden-ssh-agent.sock"),
            ]
        );
        assert_eq!(list.len(), 5);
    }

    /// What Bitwarden's help page tells people to do: export `SSH_AUTH_SOCK`
    /// as its socket. That is one agent, asked once, and it keeps the name
    /// the person gave it.
    #[test]
    fn ssh_auth_sock_pointing_at_bitwarden_is_not_asked_twice() {
        let list = candidates(
            Desktop::MacOs,
            &env(
                Some("/Users/ana/.bitwarden-ssh-agent.sock"),
                None,
                Some("/Users/ana"),
            ),
        );
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].label, "SSH_AUTH_SOCK");
        assert!(!list[0].well_known);
    }

    /// With no home directory there is nowhere to look, and what is left is
    /// what there always was.
    #[test]
    fn without_a_home_directory_only_the_named_agents_remain() {
        assert!(candidates(Desktop::Linux, &env(None, None, None)).is_empty());
        let list = candidates(Desktop::Linux, &env(Some("/tmp/agent.sock"), None, None));
        assert_eq!(sockets(&list), [PathBuf::from("/tmp/agent.sock")]);
    }

    /// A phone has no Bitwarden desktop app, so nothing is looked for in
    /// the app's home directory there; a named agent is still honoured.
    #[test]
    fn a_phone_asks_only_the_agent_it_was_told_about() {
        assert!(candidates(
            Desktop::Phone,
            &env(None, Some("/x/bw.sock"), Some("/data"))
        )
        .is_empty());
        let list = candidates(
            Desktop::Phone,
            &env(Some("/tmp/agent.sock"), None, Some("/data")),
        );
        assert_eq!(sockets(&list), [PathBuf::from("/tmp/agent.sock")]);
    }

    /// Bitwarden for Windows serves the OpenSSH pipe, so the list there is
    /// the pipe and Pageant, as before, with no socket paths.
    #[test]
    fn windows_asks_the_openssh_pipe_then_pageant() {
        let list = candidates(Desktop::Windows, &env(None, None, Some(r"C:\Users\ana")));
        let transports: Vec<&Transport> = list.iter().map(|e| &e.transport).collect();
        assert_eq!(
            transports,
            [
                &Transport::Pipe(r"\\.\pipe\openssh-ssh-agent".to_string()),
                &Transport::Pageant,
            ]
        );
        assert!(list[0].label.contains("Bitwarden"));
        assert!(list.iter().all(|endpoint| endpoint.well_known));
    }

    /// On Windows `SSH_AUTH_SOCK` is a pipe name or it is noise: Git Bash
    /// exports a unix path there, which must not be dialled.
    #[test]
    fn windows_honours_ssh_auth_sock_only_when_it_names_a_pipe() {
        let custom = candidates(
            Desktop::Windows,
            &env(Some(r"\\.\pipe\my-agent"), None, None),
        );
        assert_eq!(
            custom[0].transport,
            Transport::Pipe(r"\\.\pipe\my-agent".to_string())
        );
        assert_eq!(custom.len(), 3);

        let msys = candidates(
            Desktop::Windows,
            &env(Some("/tmp/ssh-XXXX/agent.123"), None, None),
        );
        assert_eq!(msys.len(), 2);

        // Naming the default pipe is the default pipe, asked once, however
        // it is spelled: Windows opens a pipe by either slash and in any
        // case, so each of these is the same agent as the stock one.
        for spelling in [
            r"\\.\pipe\openssh-ssh-agent",
            "//./pipe/openssh-ssh-agent",
            r"\\.\PIPE\OpenSSH-SSH-Agent",
        ] {
            let same = candidates(Desktop::Windows, &env(Some(spelling), None, None));
            assert_eq!(same.len(), 2, "{spelling}");
            assert_eq!(same[0].label, "SSH_AUTH_SOCK", "{spelling}");
            assert_eq!(
                same[0].transport,
                Transport::Pipe(WINDOWS_OPENSSH_PIPE.to_string()),
                "{spelling}"
            );
        }
    }

    #[test]
    fn a_pipe_name_is_recognised_with_either_slash() {
        let stock = Some(r"\\.\pipe\openssh-ssh-agent".to_string());
        assert_eq!(pipe_name(r"\\.\pipe\openssh-ssh-agent"), stock);
        assert_eq!(pipe_name("//./pipe/openssh-ssh-agent"), stock);
        assert_eq!(pipe_name(r"\\.\PIPE\x"), Some(r"\\.\pipe\x".to_string()));
        assert_eq!(pipe_name(r"\\.\pipe\"), None);
        assert_eq!(pipe_name("/tmp/agent.sock"), None);
        assert_eq!(pipe_name(""), None);
    }

    /// A stock pipe that is not there is silence, as a Bitwarden socket that
    /// is not there is on the other platforms; a pipe the person named is
    /// still said out loud.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_missing_pipe_is_absent_unless_the_person_named_it() {
        let pipe = || Transport::Pipe(r"\\.\pipe\deskvnc-test-no-such-agent".to_string());
        let stock = AgentEndpoint::well_known("the OpenSSH agent pipe", pipe());
        assert!(matches!(connect(&stock).await, Err(Unreachable::Absent)));
        let chosen = AgentEndpoint::named(SSH_AUTH_SOCK, pipe());
        assert!(matches!(
            connect(&chosen).await,
            Err(Unreachable::Failed(_))
        ));
    }

    /// A well known path with nothing at it is silence, not an error: it is
    /// every computer that does not run that agent.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_bitwarden_path_with_nothing_there_is_absent_not_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = AgentEndpoint::well_known(
            "the Bitwarden SSH agent",
            Transport::Socket(dir.path().join(BITWARDEN_SOCKET)),
        );
        assert!(matches!(connect(&endpoint).await, Err(Unreachable::Absent)));
    }

    /// A regular file where the socket should be is refused before anything
    /// is sent to it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_that_is_not_a_socket_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(BITWARDEN_SOCKET);
        std::fs::write(&path, b"not a socket").unwrap();
        let endpoint =
            AgentEndpoint::well_known("the Bitwarden SSH agent", Transport::Socket(path));
        assert!(matches!(
            connect(&endpoint).await,
            Err(Unreachable::Failed(_))
        ));
    }

    /// A socket file left behind by a Bitwarden that is no longer running:
    /// present, owned by us, and nobody listening.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stale_bitwarden_socket_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(BITWARDEN_SOCKET);
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(path.exists(), "the file outlives its listener");
        let endpoint =
            AgentEndpoint::well_known("the Bitwarden SSH agent", Transport::Socket(path));
        assert!(matches!(connect(&endpoint).await, Err(Unreachable::Absent)));
    }

    /// The same dead socket, when the person named it, is said out loud.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_named_agent_that_is_not_there_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = AgentEndpoint::named(
            "SSH_AUTH_SOCK",
            Transport::Socket(dir.path().join("agent.sock")),
        );
        assert!(matches!(
            connect(&endpoint).await,
            Err(Unreachable::Failed(_))
        ));
    }

    /// A live socket at the well known path is connected to.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_listening_bitwarden_socket_is_reached() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(BITWARDEN_SOCKET);
        let _listener = tokio::net::UnixListener::bind(&path).unwrap();
        let endpoint =
            AgentEndpoint::well_known("the Bitwarden SSH agent", Transport::Socket(path));
        assert!(connect(&endpoint).await.is_ok());
    }
}
