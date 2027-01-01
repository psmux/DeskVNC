//! Unattended access: reaching a machine when nobody is there to approve.
//!
//! An attended session is let in by a person clicking Allow. Here nobody is
//! there, so the machine decides from what it was told beforehand, kept in an
//! access file beside its identity key:
//!
//! * **Paired helpers.** During an ordinary attended session the person being
//!   helped can choose to let that helper in any time. The helper is recorded
//!   by the key it connected with. The encrypted handshake proves that key on
//!   every connection, so a paired helper sends no password and there is no
//!   secret to steal from it in transit or in a chat log.
//! * **A password**, optional, for a first connection when pairing in person
//!   was not possible. It is checked against an Argon2id hash, travels only
//!   inside a connection to a key the helper already named, and five wrong
//!   attempts lock password access for fifteen minutes.
//!
//! The machine keeps one identity for good, so its ID is something a helper
//! can save, and it publishes its current address to the n0 address
//! directory under that ID, which is how a helper finds it with nothing but
//! the ID. Only one session runs at a time.

use crate::{
    Abilities, Approval, Desktop, Event, HostOptions, Session,
    permissions::{self, Permissions, SystemTools},
    session::{self, Lookup},
    tools,
    wire::{self, Message},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
/// A lasting identity, for a machine or a helper.
pub use iroh::SecretKey;
use iroh::{EndpointAddr, EndpointId, endpoint::Connection};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// The shortest unattended password accepted.
pub const MIN_PASSWORD: usize = 10;
const LOCKOUT_FAILURES: usize = 5;
const LOCKOUT: Duration = Duration::from_secs(15 * 60);
// OWASP's Argon2id baseline: 19 MiB, two passes, one lane.
const ARGON_MEMORY_KIB: u32 = 19_456;
const ARGON_PASSES: u32 = 2;

/// Load this machine's or this helper's lasting key, making one the first
/// time. The file holds the key in hex and is readable by its owner only.
pub fn load_or_create_key(path: &Path) -> Result<SecretKey> {
    if let Ok(text) = std::fs::read_to_string(path) {
        let bytes: [u8; 32] = hex_decode(text.trim())
            .and_then(|b| b.try_into().ok())
            .context("The identity file is damaged. Remove it to make a new identity")?;
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let key = SecretKey::generate();
    write_private(path, hex_encode(&key.to_bytes()).as_bytes())?;
    Ok(key)
}

/// Load a key [`load_or_create_key`] made, and never make one. For the copy
/// at the sign in screen, which reads the person's machine key as root: it
/// is never read through a link, and a missing key stays missing rather
/// than being made by root in the person's folder.
pub fn load_key(path: &Path) -> Result<SecretKey> {
    let bytes = crate::owned::read(path, 4096)
        .with_context(|| format!("Cannot read {}", path.display()))?;
    let bytes: [u8; 32] = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| hex_decode(text.trim()))
        .and_then(|b| b.try_into().ok())
        .context("The identity file is damaged. Remove it to make a new identity")?;
    Ok(SecretKey::from_bytes(&bytes))
}

/// The ID a helper connects to, for this key.
pub fn machine_id(key: &SecretKey) -> String {
    key.public().to_string()
}

/// Who may come in unattended, and whether anyone may at all.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Access {
    /// Off means every unattended connection is refused, paired or not.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub helpers: Vec<Helper>,
    /// Argon2id, as `salt$hash` in hex. Never the password itself.
    #[serde(default)]
    password: Option<String>,
    /// What this computer allows any helper at all, chosen when unattended
    /// access is set up. Each helper's own entry, or the password, narrows
    /// it further. Saved before it existed, it allows what helpers could do
    /// then.
    #[serde(default)]
    pub computer: Permissions,
    /// What a helper who connects with the password gets. `None` until the
    /// person chooses, which keeps what the password always granted:
    /// viewing and control ([`Permissions::password_before`]), and no
    /// pairing.
    #[serde(default)]
    pub password_permissions: Option<Permissions>,
    /// Whether the copy the service starts at the sign in screen goes on
    /// answering for this computer after somebody signs in, rather than
    /// handing the ID to the app in the tray, so the computer stays
    /// reachable even when that app is closed. Windows only. On unless the
    /// person turned it off, including for every file saved before it
    /// existed.
    #[serde(default = "yes")]
    pub keep_answering: bool,
    /// Which account helper commands and files run as when the service
    /// answers and somebody is signed in. Windows only.
    #[serde(default)]
    pub run_as: permissions::RunAs,
}

impl Default for Access {
    fn default() -> Self {
        Self {
            enabled: false,
            helpers: Vec::new(),
            password: None,
            computer: Permissions::default(),
            password_permissions: None,
            keep_answering: true,
            run_as: permissions::RunAs::Person,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Helper {
    /// The helper's key, as proved by the handshake.
    pub id: String,
    /// The name the helper gave when they were paired.
    pub name: String,
    /// Whether they may use mouse and keyboard, or only watch.
    #[serde(default = "yes")]
    pub control: bool,
    /// Whether their tools may run commands and copy files. Off unless the
    /// person turned it on for this helper, including for every helper paired
    /// before it existed.
    #[serde(default)]
    pub tools: bool,
    /// Whether they see what the person copies while they are connected.
    /// Off unless the person turned it on for this helper, including for
    /// every helper paired before it existed, and always off at the sign in
    /// screen.
    #[serde(default)]
    pub clipboard: bool,
    /// Whether they reach the lock screen, the sign in screen and UAC
    /// prompts. On for every helper paired before it existed, as they could.
    #[serde(default = "yes")]
    pub secure_desktop: bool,
    /// Whether they may type into windows that run as administrator.
    #[serde(default = "yes")]
    pub elevated: bool,
    /// Whether they hear the computer's sound.
    #[serde(default = "yes")]
    pub sound: bool,
    /// Shown ticked when an administrator let this helper run commands as
    /// the system account. Only a mirror for the screen: the grant itself is
    /// in [`SystemTools`], which the person's own programs cannot change.
    #[serde(default)]
    pub system_tools: bool,
    /// Paired when they connected with the password.
    #[serde(default)]
    pub by_password: bool,
    /// Unix seconds.
    pub added: u64,
}
impl Helper {
    /// What this helper may do, as one list.
    pub fn permissions(&self) -> Permissions {
        Permissions {
            control: self.control,
            secure_desktop: self.secure_desktop,
            elevated: self.elevated,
            tools: self.tools,
            clipboard: self.clipboard,
            sound: self.sound,
            system_tools: self.system_tools,
        }
    }
    /// Change everything this helper may do at once.
    pub fn set_permissions(&mut self, p: Permissions) {
        self.control = p.control;
        self.secure_desktop = p.secure_desktop;
        self.elevated = p.elevated;
        self.tools = p.tools;
        self.clipboard = p.clipboard;
        self.sound = p.sound;
        self.system_tools = p.system_tools;
    }
}
fn yes() -> bool {
    true
}
impl Access {
    /// Read the access file. A missing file is no access at all.
    /// Never through a link, and never a file past a megabyte: the copy at
    /// the sign in screen reads it as root, from a folder the person owns.
    pub fn load(path: &Path) -> Result<Self> {
        match crate::owned::read(path, crate::owned::READ_LIMIT) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).context("The unattended access settings are damaged")
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).context("Cannot read the unattended access settings"),
        }
    }
    /// Write the access file, readable by its owner only, replacing it whole
    /// so a crash mid write never leaves half a list.
    pub fn save(&self, path: &Path) -> Result<()> {
        write_private(path, &serde_json::to_vec_pretty(self)?)
    }
    /// Let this helper in any time. Replaces an earlier entry for the same key.
    pub fn trust(&mut self, id: &str, name: &str, control: bool) -> Result<()> {
        EndpointId::from_str(id.trim()).map_err(|_| anyhow!("That is not a helper ID"))?;
        ensure!(
            !name.trim().is_empty() && name.len() <= 80 && !name.chars().any(char::is_control),
            "Enter a helper name of at most 80 bytes"
        );
        self.helpers.retain(|h| h.id != id.trim());
        self.helpers.push(Helper {
            id: id.trim().to_string(),
            name: name.trim().to_string(),
            control,
            tools: false,
            clipboard: false,
            secure_desktop: true,
            elevated: true,
            sound: true,
            system_tools: false,
            by_password: false,
            added: wire::now(),
        });
        Ok(())
    }
    /// Pair a helper with exactly `permissions`, replacing an earlier entry
    /// for the same key. Running commands as the system account is never
    /// carried over: an administrator grants that to each helper apart.
    pub fn pair(
        &mut self,
        id: &str,
        name: &str,
        permissions: Permissions,
        by_password: bool,
    ) -> Result<()> {
        self.trust(id, name, permissions.control)?;
        if let Some(helper) = self.helpers.iter_mut().find(|h| h.id == id.trim()) {
            helper.set_permissions(Permissions {
                system_tools: false,
                ..permissions
            });
            helper.by_password = by_password;
        }
        Ok(())
    }
    /// Change what a paired helper may do. `false` when no helper has that
    /// ID.
    pub fn set_helper(&mut self, id: &str, permissions: Permissions) -> bool {
        match self.helpers.iter_mut().find(|h| h.id == id.trim()) {
            Some(helper) => {
                helper.set_permissions(permissions);
                true
            }
            None => false,
        }
    }
    /// What the password grants now.
    pub fn password_grants(&self) -> Permissions {
        self.password_permissions
            .unwrap_or(Permissions::password_before())
    }
    /// Whether the person has chosen what the password grants, which also
    /// pairs a helper who connects with it.
    pub fn password_chosen(&self) -> bool {
        self.password_permissions.is_some()
    }
    /// Allow or stop a paired helper's commands and file requests. `false`
    /// when no helper has that ID.
    pub fn allow_tools(&mut self, id: &str, allowed: bool) -> bool {
        match self.helpers.iter_mut().find(|h| h.id == id.trim()) {
            Some(helper) => {
                helper.tools = allowed;
                true
            }
            None => false,
        }
    }
    /// Let a paired helper see what the person copies, or stop it. `false`
    /// when no helper has that ID.
    pub fn allow_clipboard(&mut self, id: &str, allowed: bool) -> bool {
        match self.helpers.iter_mut().find(|h| h.id == id.trim()) {
            Some(helper) => {
                helper.clipboard = allowed;
                true
            }
            None => false,
        }
    }
    pub fn forget(&mut self, id: &str) {
        self.helpers.retain(|h| h.id != id);
    }
    /// Set the unattended password, or remove it with `None`.
    pub fn set_password(&mut self, password: Option<&str>) -> Result<()> {
        let Some(password) = password else {
            self.password = None;
            return Ok(());
        };
        ensure!(
            password.chars().count() >= MIN_PASSWORD,
            "Use at least {MIN_PASSWORD} characters for an unattended password"
        );
        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt).map_err(|e| anyhow!("Cannot make a salt: {e}"))?;
        let hash = derive(password, &salt)?;
        self.password = Some(format!("{}${}", hex_encode(&salt), hex_encode(&hash)));
        Ok(())
    }
    pub fn has_password(&self) -> bool {
        self.password.is_some()
    }
    fn helper(&self, id: &str) -> Option<&Helper> {
        self.helpers.iter().find(|h| h.id == id)
    }
    fn password_matches(&self, password: &str) -> bool {
        use subtle::ConstantTimeEq;
        let Some((salt, hash)) = self.password.as_deref().and_then(|p| p.split_once('$')) else {
            return false;
        };
        let (Some(salt), Some(hash)) = (hex_decode(salt), hex_decode(hash)) else {
            return false;
        };
        derive(password, &salt).is_ok_and(|candidate| bool::from(candidate.ct_eq(&hash)))
    }
}
fn derive(password: &str, salt: &[u8]) -> Result<[u8; 32]> {
    let params = argon2::Params::new(ARGON_MEMORY_KIB, ARGON_PASSES, 1, Some(32))
        .map_err(|e| anyhow!("{e}"))?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = [0u8; 32];
    argon
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .map_err(|e| anyhow!("{e}"))?;
    Ok(out)
}

/// How long the person at the computer has to answer a helper who asks.
/// The helper waits a little longer than this for the grant.
pub const ASK_TIMEOUT: Duration = Duration::from_secs(60);

/// The person's answer to a helper who asked to come in.
pub struct Asked {
    pub approval: Approval,
    /// Let their tools run commands and copy files.
    pub tools: bool,
    /// Let them see what the person copies.
    pub clipboard: bool,
    /// Pair them, so they come in later without asking.
    pub pair: bool,
}

/// What an unattended machine reports while it listens.
pub enum Notice {
    /// Listening, and reachable by `machine`. `address` is the full current
    /// address, for a helper on the same network or a test.
    Ready {
        machine: String,
        address: EndpointAddr,
    },
    Status(String),
    /// A helper is in. Whoever holds `session` owns it: dropping it, or
    /// calling `stop`, ends it, and `set_control` changes what the helper
    /// may do, exactly as in an attended session.
    Connected {
        name: String,
        peer: String,
        control: bool,
        /// Let in by the unattended password rather than a pairing.
        by_password: bool,
        /// What this connection was granted, after every limit.
        permissions: Permissions,
        session: Session,
    },
    /// A helper who connected with the password is now paired with what
    /// the password grants. Already saved, unless this is the copy at the
    /// sign in screen, which never writes the person's settings and leaves
    /// it to the app to save when the person signs in.
    Paired {
        name: String,
        peer: String,
        permissions: Permissions,
    },
    /// A helper that is not paired, and has no password, asks to come in.
    /// The person at the computer answers on `answer`. Nobody answering
    /// within a minute, or dropping it, turns the helper away.
    Ask {
        name: String,
        peer: String,
        /// The helper can send commands and file requests.
        tools: bool,
        /// The helper can carry clipboard text, so the person can be asked
        /// whether it may see what they copy.
        clipboard: bool,
        answer: tokio::sync::oneshot::Sender<Asked>,
    },
    /// A helper was turned away, and why.
    Refused {
        name: String,
        peer: String,
        reason: String,
    },
    /// The listener stopped, for good.
    Finished(Result<()>),
}
pub struct Listener {
    pub notices: mpsc::Receiver<Notice>,
    cancel: CancellationToken,
}
impl Listener {
    /// Stop listening. A session in progress ends with it.
    pub fn stop(&self) {
        self.cancel.cancel();
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Listen for unattended helpers as the machine `key` names. `access_path`
/// is read again on every knock, so a change made in another window or by
/// another process applies to the next connection with nothing restarted.
pub fn listen<F>(options: HostOptions, key: SecretKey, access_path: PathBuf, desktop: F) -> Listener
where
    F: Fn() -> Result<Box<dyn Desktop>> + Send + Sync + 'static,
{
    spawn_listener(options, key, access_path, false, None, None, desktop)
}

/// Listen as [`listen`] does, on a computer where nobody has signed in yet.
/// Nobody is there to approve a helper who is not paired, so one is turned
/// away rather than asked about, and nothing is offered to a helper's tools:
/// at the sign in screen a command would run as the system, not as a person.
pub fn listen_at_login<F>(
    options: HostOptions,
    key: SecretKey,
    access_path: PathBuf,
    desktop: F,
) -> Listener
where
    F: Fn() -> Result<Box<dyn Desktop>> + Send + Sync + 'static,
{
    spawn_listener(options, key, access_path, true, None, None, desktop)
}

/// Listen as [`listen_at_login`] does, and let a helper's tools run
/// commands as the system account where the administrator's file at
/// `system_tools` (see [`SystemTools`]) says so for that helper, and the
/// helper's own permissions and this computer's allow it too.
pub fn listen_at_login_with_system_tools<F>(
    options: HostOptions,
    key: SecretKey,
    access_path: PathBuf,
    system_tools: PathBuf,
    desktop: F,
) -> Listener
where
    F: Fn() -> Result<Box<dyn Desktop>> + Send + Sync + 'static,
{
    spawn_listener(
        options,
        key,
        access_path,
        true,
        Some(system_tools),
        None,
        desktop,
    )
}

/// How long to wait before listening again, as [`relisten_wait`], but never
/// more than a few seconds in the first minutes after the program started:
/// at boot the network often comes up a little after the app, and a backoff
/// meant for a network that stays down left a computer that had just started
/// out of reach for up to a minute more.
pub fn relisten_wait_since(previous: Duration, running: Duration) -> Duration {
    const STARTING: Duration = Duration::from_secs(180);
    const QUICK: Duration = Duration::from_secs(3);
    let wait = relisten_wait(previous);
    if running < STARTING {
        wait.min(QUICK)
    } else {
        wait
    }
}

/// How long to wait before listening again after a listener stopped, given
/// the wait before the last try (zero the first time). It doubles from two
/// seconds to a minute, so a network that stays down is tried now and then
/// rather than on every tick, and each try has ended before the next.
pub fn relisten_wait(previous: Duration) -> Duration {
    const FIRST: Duration = Duration::from_secs(2);
    const MOST: Duration = Duration::from_secs(60);
    if previous.is_zero() {
        FIRST
    } else {
        (previous * 2).min(MOST)
    }
}

/// What the copy the Windows service starts needs to go on answering after
/// somebody signs in with every feature the app in the tray has.
#[derive(Clone)]
pub struct ServiceHooks {
    /// Whether somebody is signed in to the session this copy shows. Asked
    /// for each helper, and again while each is connected, so a helper who
    /// connected at the sign in screen gets the signed in rules once the
    /// person signs in.
    pub signed_in: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The person signed in, as an account a helper's commands and files
    /// can run as; with `true`, with their full administrator rights.
    pub person: Arc<dyn Fn(bool) -> Result<Arc<dyn tools::Account>> + Send + Sync>,
}

/// Listen as [`listen_at_login_with_system_tools`] does, for the copy the
/// Windows service starts, which answers as this computer before and after
/// anyone signs in. While nobody is signed in the sign in screen rules apply;
/// once somebody is, the rules the app in the tray uses, with commands and
/// files run as [`Access::run_as`] says.
pub fn listen_from_service<F>(
    options: HostOptions,
    key: SecretKey,
    access_path: PathBuf,
    system_tools: Option<PathBuf>,
    service: ServiceHooks,
    desktop: F,
) -> Listener
where
    F: Fn() -> Result<Box<dyn Desktop>> + Send + Sync + 'static,
{
    spawn_listener(
        options,
        key,
        access_path,
        true,
        system_tools,
        Some(service),
        desktop,
    )
}
#[allow(clippy::too_many_arguments)]
fn spawn_listener<F>(
    options: HostOptions,
    key: SecretKey,
    access_path: PathBuf,
    login: bool,
    system_tools: Option<PathBuf>,
    service: Option<ServiceHooks>,
    desktop: F,
) -> Listener
where
    F: Fn() -> Result<Box<dyn Desktop>> + Send + Sync + 'static,
{
    let (notices_tx, notices) = mpsc::channel(32);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let desktop = Arc::new(desktop);
    tokio::spawn(async move {
        let result = tokio::select! {
            biased;
            _ = stop.cancelled() => Ok(()),
            result = run_listener(&notices_tx, &stop, options, key, &access_path, login, system_tools, service, desktop) => result,
        };
        let _ = notices_tx.send(Notice::Finished(result)).await;
    });
    Listener { notices, cancel }
}

#[allow(clippy::too_many_arguments)]
async fn run_listener<F>(
    notices: &mpsc::Sender<Notice>,
    stop: &CancellationToken,
    options: HostOptions,
    key: SecretKey,
    access_path: &Path,
    login: bool,
    system_tools: Option<PathBuf>,
    service: Option<ServiceHooks>,
    desktop: Arc<F>,
) -> Result<()>
where
    F: Fn() -> Result<Box<dyn Desktop>> + Send + Sync + 'static,
{
    let machine = machine_id(&key);
    let endpoint = session::endpoint_with(&options, Some(key), Lookup::Publish).await?;
    // A helper being served holds a seat until it has been told how its
    // session ended, so the endpoint closes only after that.
    let seats = Arc::new(tokio::sync::Semaphore::new(MAX_HELPERS));
    let _close = Closing(endpoint.clone(), seats.clone());
    // Say which computer this is to a helper that dialled the address. On
    // the random port of a machine that could not have the usual one this
    // costs nothing and still serves a helper told the port.
    let sockets = endpoint.bound_sockets();
    let answering = crate::direct::answer(sockets.clone(), endpoint.id(), stop.child_token());
    // Tell the local network too, so a scan lists this machine even on a
    // random port. Only where it answers by address anyway: a machine held
    // to one private interface stays off the LAN's multicast.
    let _advertised = match sockets.first() {
        Some(socket) if answering > 0 && options.bind_ip.is_none() => {
            let name = crate::nearby::computer_name();
            crate::nearby::advertise(endpoint.id(), socket.port(), &name)
        }
        _ => None,
    };
    if answering == 0 || !sockets.iter().any(|s| s.port() == crate::direct::PORT) {
        let _ = notices
            .send(Notice::Status(format!(
                "Port {} is taken, so helpers must connect by machine ID",
                crate::direct::PORT
            )))
            .await;
    }
    if options.relay {
        // Answered from the first moment, on the local network at least,
        // rather than after waiting up to 12 seconds for the relay. At boot
        // the network is often not up yet: the relay is then nudged every
        // few seconds until it answers, and the person is told when it does.
        let endpoint = endpoint.clone();
        let notices = notices.clone();
        let stop = stop.child_token();
        tokio::spawn(async move {
            tokio::select! {
                _ = stop.cancelled() => {}
                _ = async {
                    relay_online(&endpoint, &notices).await;
                    keep_relay(&endpoint, &notices).await;
                } => {}
            }
        });
    }
    notices
        .send(Notice::Ready {
            machine,
            address: endpoint.addr(),
        })
        .await
        .map_err(|_| anyhow!("Nobody is listening for notices"))?;
    let door = Arc::new(Door {
        notices: notices.clone(),
        stop: stop.clone(),
        access_path: access_path.to_path_buf(),
        login,
        system_tools,
        service,
        desktop,
        throttle: tokio::sync::Mutex::new(Throttle::default()),
        seats,
        asking: Arc::new(tokio::sync::Mutex::new(())),
    });
    loop {
        let incoming = endpoint.accept().await.context("The listener closed")?;
        // Each knock is read, checked and asked about on its own, so one
        // that is slow to speak, or one the person is still deciding about,
        // leaves the computer answering everyone else.
        let door = door.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = stop.cancelled() => {}
                _ = knock(door, incoming) => {}
            }
        });
    }
}

/// How often the listener looks at whether it is still registered with its
/// relay, and how long it may have gone before it registers again.
const RELAY_CHECK: Duration = Duration::from_secs(3);
const RELAY_LOST: Duration = Duration::from_secs(6);

/// Whether the relay connection, gone since `since` as far as the listener
/// has seen (`None` while connected), has been gone long enough to register
/// again.
fn relay_lost(connected: bool, since: &mut Option<Instant>, now: Instant) -> bool {
    if connected {
        *since = None;
        return false;
    }
    now.duration_since(*since.get_or_insert(now)) >= RELAY_LOST
}

/// Stay registered with the relay for as long as this listens. The relay
/// drops a computer when another program registers with the same ID, as a
/// second copy did at sign in, and the endpoint's own retries can then
/// wait minutes. Here a lost registration is noticed within seconds and
/// the endpoint nudged until it is back.
async fn keep_relay(endpoint: &iroh::Endpoint, notices: &mpsc::Sender<Notice>) {
    use iroh::Watcher;
    let mut since = None;
    loop {
        tokio::time::sleep(RELAY_CHECK).await;
        let connected = endpoint
            .home_relay_status()
            .get()
            .into_iter()
            .any(|status| status.is_connected());
        if !relay_lost(connected, &mut since, Instant::now()) {
            continue;
        }
        let _ = notices
            .send(Notice::Status(
                "Lost the relay; registering again so helpers anywhere can connect".into(),
            ))
            .await;
        endpoint.network_change().await;
        relay_online(endpoint, notices).await;
        since = None;
    }
}
/// How soon the relay is nudged again while it does not answer, at first.
const RELAY_NUDGE: Duration = Duration::from_secs(3);
/// What a nudge waits up to, once the relay has stayed away a while.
const RELAY_NUDGE_MOST: Duration = Duration::from_secs(30);

/// The waits between nudges to a relay that does not answer: every few
/// seconds for the first minute, as at boot, then less often.
fn relay_nudges() -> impl Iterator<Item = Duration> {
    std::iter::repeat_n(RELAY_NUDGE, 20).chain(std::iter::successors(Some(RELAY_NUDGE * 2), |d| {
        Some((*d * 2).min(RELAY_NUDGE_MOST))
    }))
}

/// Wait for the relay, telling the person if it takes a while and when it
/// answers. Each nudge tells the endpoint the network may have changed,
/// which makes it look at its interfaces and try the relay again now rather
/// than when its own backoff says.
async fn relay_online(endpoint: &iroh::Endpoint, notices: &mpsc::Sender<Notice>) {
    if tokio::time::timeout(Duration::from_secs(12), endpoint.online())
        .await
        .is_ok()
    {
        return;
    }
    let _ = notices
        .send(Notice::Status(
            "The relay is not reachable yet. Helpers on this network can connect now, and helpers elsewhere once it is".into(),
        ))
        .await;
    for wait in relay_nudges() {
        if tokio::time::timeout(wait, endpoint.online()).await.is_ok() {
            let _ = notices
                .send(Notice::Status(
                    "The relay is reachable. Helpers anywhere can connect".into(),
                ))
                .await;
            return;
        }
        endpoint.network_change().await;
    }
}

/// What every knock on an unattended computer shares.
struct Door<F> {
    notices: mpsc::Sender<Notice>,
    stop: CancellationToken,
    access_path: PathBuf,
    login: bool,
    /// The administrator's file saying who may run commands as the system
    /// account, only for the copy at the sign in screen.
    system_tools: Option<PathBuf>,
    /// Set for the copy the Windows service starts, which goes on answering
    /// after somebody signs in (see [`listen_from_service`]).
    service: Option<ServiceHooks>,
    desktop: Arc<F>,
    /// Wrong passwords, counted across every helper.
    throttle: tokio::sync::Mutex<Throttle>,
    seats: Arc<tokio::sync::Semaphore>,
    /// Held while the person is asked about a helper. They answer one at a
    /// time, so a second helper is told they are busy rather than given a
    /// prompt that would replace the first under their hand.
    asking: Arc<tokio::sync::Mutex<()>>,
}

/// What a helper may do on the copy the service starts: the sign in screen
/// rules while nobody is signed in, the app's rules once somebody is. With
/// commands set to run as the system account, only a helper the
/// administrator's file allows may run them, as at the sign in screen.
#[allow(clippy::too_many_arguments)]
fn service_permissions(
    granted: Permissions,
    computer: Permissions,
    offered_tools: bool,
    offered_clipboard: bool,
    signed_in: bool,
    run_as: permissions::RunAs,
    system_ok: bool,
) -> Permissions {
    if signed_in && run_as != permissions::RunAs::System {
        return permissions::effective(
            granted,
            computer,
            offered_tools,
            offered_clipboard,
            false,
            system_ok,
        );
    }
    let mut p = permissions::effective(
        granted,
        computer,
        offered_tools,
        offered_clipboard,
        true,
        system_ok,
    );
    if signed_in {
        p.clipboard = granted.and(computer).clipboard && offered_clipboard;
    }
    p
}

/// Which account a request runs as on the copy the service starts (see
/// [`tools::Who`]). Never the system account in place of a person who is
/// not there: that is only for a helper `system_ok` allows.
fn service_who(
    run_as: permissions::RunAs,
    system_ok: bool,
    signed_in: bool,
    person: &(dyn Fn(bool) -> Result<Arc<dyn tools::Account>> + Send + Sync),
) -> Result<Option<Arc<dyn tools::Account>>> {
    use permissions::RunAs;
    match (signed_in, run_as) {
        (true, RunAs::Person) => person(false).map(Some),
        (true, RunAs::Administrator) => person(true).map(Some),
        _ if system_ok => Ok(None),
        (false, _) => bail!(
            "Nobody is signed in on that computer, so commands and files wait until somebody is"
        ),
        (true, RunAs::System) => bail!(
            "That computer runs helper commands as the system account, which its administrator has not allowed for you"
        ),
    }
}
async fn knock<F>(door: Arc<Door<F>>, incoming: iroh::endpoint::Incoming)
where
    F: Fn() -> Result<Box<dyn Desktop>> + Send + Sync + 'static,
{
    let Door {
        notices,
        stop,
        access_path,
        login,
        system_tools,
        service,
        desktop,
        throttle,
        seats,
        asking,
    } = &*door;
    // The copy at the sign in screen, or the one the service starts, which
    // follows the sign in rules only while nobody is signed in.
    let copy_at_login = *login;
    let login = copy_at_login && !service.as_ref().is_some_and(|s| (s.signed_in)());
    let knock = async {
        let connection = incoming.await?;
        let (send, mut recv) = connection.accept_bi().await?;
        let message: Message = wire::read(&mut recv).await?;
        Ok::<_, anyhow::Error>((connection, send, recv, message))
    };
    let Ok(Ok((connection, send, recv, message))) =
        tokio::time::timeout(Duration::from_secs(5), knock).await
    else {
        return;
    };
    let peer = connection.remote_id().to_string();
    let Message::Knock {
        version: 2,
        name,
        password,
        tools,
        jpeg,
        tiles,
        video,
        clipboard,
        notices: host_notices,
        desktop: host_desktop,
        displays: host_displays,
    } = message
    else {
        refuse(connection, send, "This computer accepts only unattended connections on this ID. Ask for an invitation instead".into());
        return;
    };
    let name = if !name.trim().is_empty() && name.len() <= 80 && !name.chars().any(char::is_control)
    {
        name.trim().to_string()
    } else {
        "Unnamed helper".to_string()
    };
    let access = Access::load(access_path);
    let decision = match &access {
        Ok(access) => authorize(access, &peer, password.as_deref(), throttle).await,
        Err(error) => Decision::Refuse(format!("{error:#}")),
    };
    let access = access.unwrap_or_default();
    let decision = match decision {
        Decision::Ask if login => Decision::Refuse(
            "Nobody has signed in on that computer, so nobody can approve you. Ask to be paired, or use its unattended password".into(),
        ),
        Decision::Ask => {
            ask(
                notices,
                asking,
                &connection,
                access_path,
                &name,
                &peer,
                Offered { tools, clipboard },
            )
            .await
        }
        other => other,
    };
    let granted = match decision {
        Decision::Grant(granted) => granted,
        Decision::Ask => unreachable!("answered above"),
        Decision::Refuse(reason) => {
            refuse(connection, send, reason.clone());
            let _ = notices.send(Notice::Refused { name, peer, reason }).await;
            return;
        }
    };
    // At the sign in screen a command would run as the system, which only
    // an administrator's file allows, and whatever is copied there is most
    // likely a password.
    let admin = system_tools.as_deref().map(SystemTools::load);
    let system_ok = copy_at_login
        && admin
            .as_ref()
            .is_some_and(|admin| admin.allows(&peer, granted.by_password));
    // The copy the service starts: what a helper may do follows whether
    // somebody is signed in, now and while it is connected.
    let run_as = match access.run_as {
        permissions::RunAs::Administrator if !admin.as_ref().is_some_and(|a| a.tools_elevated) => {
            permissions::RunAs::Person
        }
        run_as => run_as,
    };
    let decide = {
        let (granted, computer) = (granted.permissions, access.computer);
        move |signed_in: bool| {
            service_permissions(
                granted, computer, tools, clipboard, signed_in, run_as, system_ok,
            )
        }
    };
    let p = if service.is_some() {
        decide(!login)
    } else {
        permissions::effective(
            granted.permissions,
            access.computer,
            tools,
            clipboard,
            login,
            system_ok,
        )
    };
    if login && !p.secure_desktop {
        let reason = "That computer does not let you in at its sign in screen or lock screen. Try again once somebody has signed in and unlocked it".to_string();
        refuse(connection, send, reason.clone());
        let _ = notices.send(Notice::Refused { name, peer, reason }).await;
        return;
    }
    let control = p.control;
    // Said to the helper: a helper that can send commands is told at the
    // sign in screen that they wait for somebody to sign in, unless it may
    // run them as the system account.
    // The copy the service starts offers them to a helper who will have
    // them once somebody signs in, and turns them on then.
    let tools = tools && (!login || p.tools || (service.is_some() && decide(true).tools));
    // A helper who came in with the password is paired with what the
    // password grants, so it reconnects without it, once the person has
    // chosen that list. Running commands as the system account is never
    // passed on.
    if granted.by_password && access.password_chosen() {
        let paired = Permissions {
            system_tools: false,
            ..granted.permissions
        };
        let saved = if copy_at_login {
            // The copy at the sign in screen never writes the person's
            // settings; the app saves it when they sign in.
            Ok(())
        } else {
            Access::load(access_path).and_then(|mut access| {
                access.pair(&peer, &name, paired, true)?;
                access.save(access_path)
            })
        };
        match saved {
            Ok(()) => {
                let _ = notices
                    .send(Notice::Paired {
                        name: name.clone(),
                        peer: peer.clone(),
                        permissions: paired,
                    })
                    .await;
            }
            Err(error) => {
                let _ = notices
                    .send(Notice::Status(format!("Could not pair {name}: {error:#}")))
                    .await;
            }
        }
    }
    let Ok(seat) = seats.clone().try_acquire_owned() else {
        let reason = format!(
            "That computer already has {MAX_HELPERS} helpers connected. Try again when one leaves"
        );
        refuse(connection, send, reason.clone());
        let _ = notices.send(Notice::Refused { name, peer, reason }).await;
        return;
    };
    let (session, mut worker) = session::channels();
    worker.tools_tx.send_replace(p.tools);
    worker.clipboard_read.send_replace(p.clipboard);
    // The helper's permission decides whether it may hear this computer.
    worker.audio.allowed.send_replace(p.sound);
    let desktop = desktop.clone();
    let (secure_desktop, elevated) = (p.secure_desktop, p.elevated);
    // The session ends when whoever holds it lets go, or when this
    // listener stops: either cancels the same token.
    let ended = session.cancel_token();
    if let Some(service) = service.clone() {
        // Each request asks again which account it runs as, so one sent
        // after the person signs out never runs as them, or as the system.
        let (signed_in, person) = (service.signed_in.clone(), service.person.clone());
        worker.who = Some(Arc::new(move || {
            service_who(run_as, system_ok, signed_in(), &*person)
        }));
        // A helper who connected at the sign in screen gets the signed in
        // rules when the person signs in, on the same connection, and the
        // sign in screen rules again if they sign out.
        let tools_tx = worker.tools_tx.clone();
        let clipboard_tx = worker.clipboard_read.clone();
        let audio = worker.audio.clone();
        let (ended, stop) = (ended.clone(), stop.clone());
        let mut was = !login;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = ended.cancelled() => return,
                    _ = stop.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                let now = (service.signed_in)();
                if now == was {
                    continue;
                }
                was = now;
                let p = decide(now);
                if tools {
                    tools_tx.send_replace(p.tools);
                }
                clipboard_tx.send_replace(p.clipboard);
                audio.allowed.send_replace(p.sound);
            }
        });
    }
    if notices
        .send(Notice::Connected {
            name: name.clone(),
            peer: peer.clone(),
            control,
            by_password: granted.by_password,
            permissions: p,
            session,
        })
        .await
        .is_err()
    {
        // Nobody holds the listener any more, so it is stopping.
        return;
    }
    // Each helper is served on its own, so a second one is answered while
    // the first is still in, instead of finding the computer silent.
    let stop = stop.clone();
    let notices = notices.clone();
    tokio::spawn(async move {
        let _seat = seat;
        let result = tokio::select! {
            _ = stop.cancelled() => Ok(()),
            _ = ended.cancelled() => Ok(()),
            result = session::serve(&mut worker, &connection, send, recv, peer, session::Offer { control, tools, clipboard, notices: host_notices, desktop_notices: host_notices && host_desktop, displays: host_displays }, wire::Screens::from_hello(jpeg, tiles, &video), move || desktop().map(|mut desktop| {
                desktop.limit(secure_desktop, elevated);
                desktop
            })) => result,
        };
        // The app stopping, for an update or a restart, ends nothing the
        // person decided, so the helper is told the link went and
        // connects again once the computer is back. Quitting also drops
        // whoever holds the session, so the session may have ended as
        // closed a moment before this saw the stop: the stop still wins.
        let result = if stop.is_cancelled() {
            Err(session::link_lost(anyhow!(
                "DeskVNC Support on that computer stopped"
            )))
        } else {
            result
        };
        session::close_served(&connection, &result);
        // Whoever holds the session hears that it ended, so a banner
        // saying the helper is in does not outlive the helper.
        let reason = result.as_ref().err().map(|error| format!("{error:#}"));
        let _ = worker
            .emit(Event::Finished(match &reason {
                Some(reason) => Err(anyhow!("{reason}")),
                None => Ok(()),
            }))
            .await;
        if let Some(reason) = reason {
            let _ = notices
                .send(Notice::Status(format!("{name}'s session ended: {reason}")))
                .await;
        }
    });
}

/// How many helpers may be connected unattended at once.
pub const MAX_HELPERS: usize = 8;

/// Tell a helper why it was turned away, and close once it has heard.
///
/// Closing at once could beat the message to the helper, which then saw only
/// "connection lost" and no reason. The helper closes when it reads the
/// refusal; three seconds is the most this waits for it, off the listener so
/// the next knock is not held up.
fn refuse(
    connection: iroh::endpoint::Connection,
    mut send: iroh::endpoint::SendStream,
    reason: String,
) {
    tokio::spawn(async move {
        let _ = wire::write(&mut send, &Message::Refused(reason)).await;
        let _ = send.finish();
        let _ = tokio::time::timeout(Duration::from_secs(3), connection.closed()).await;
        connection.close(0u8.into(), b"refused");
    });
}

/// What happens to a helper that knocks.
#[derive(Debug, PartialEq, Eq)]
enum Decision {
    /// In, with what it may do.
    Grant(Granted),
    /// Not paired and no password: the person at the computer decides.
    Ask,
    Refuse(String),
}

/// What a helper let in may do.
#[derive(Debug, PartialEq, Eq)]
struct Granted {
    /// Before the computer's own limits and where it connects.
    permissions: Permissions,
    /// Let in by the password, not a pairing or the person.
    by_password: bool,
}
impl Granted {
    /// What the person at the computer allowed when asked: the rest of the
    /// list as a new pairing starts, and never the system account.
    fn asked(control: bool, tools: bool, clipboard: bool) -> Self {
        Self {
            permissions: Permissions {
                control,
                tools,
                clipboard,
                ..Permissions::select_all()
            },
            by_password: false,
        }
    }
}
/// What a helper said it can do beyond the screen, which the person is asked
/// about.
struct Offered {
    tools: bool,
    clipboard: bool,
}

/// Ask the person at the computer about a helper, and pair it if they say so.
///
/// The question is withdrawn if the helper leaves first: dropping the
/// reply closes the answer, which is how the window knows to take it down.
async fn ask(
    notices: &mpsc::Sender<Notice>,
    asking: &tokio::sync::Mutex<()>,
    connection: &iroh::endpoint::Connection,
    access_path: &Path,
    name: &str,
    peer: &str,
    offered: Offered,
) -> Decision {
    let Offered { tools, clipboard } = offered;
    let Ok(_asking) = asking.try_lock() else {
        return Decision::Refuse("The person at that computer is already answering another helper. Try again in a minute".into());
    };
    let (answer, reply) = tokio::sync::oneshot::channel();
    if notices
        .send(Notice::Ask {
            name: name.to_string(),
            peer: peer.to_string(),
            tools,
            clipboard,
            answer,
        })
        .await
        .is_err()
    {
        return Decision::Refuse("Nobody is at that computer to approve you".into());
    }
    let answered = tokio::select! {
        _ = connection.closed() => return Decision::Refuse("The helper left before anyone answered".into()),
        answered = tokio::time::timeout(ASK_TIMEOUT, reply) => answered,
    };
    let asked = match answered {
        Ok(Ok(asked)) => asked,
        // Dropped unanswered: nothing there could put the question to a
        // person, as at a sign in screen with nobody signed in.
        Ok(Err(_)) => return Decision::Refuse("Nobody at that computer can approve you right now. Connect with its unattended password, or ask the person there to pair you".into()),
        Err(_) => return Decision::Refuse("Nobody answered at that computer within a minute. Ask the person there to approve you, or to pair you".into()),
    };
    let control = match asked.approval {
        Approval::Deny => {
            return Decision::Refuse("The person at that computer declined this connection".into());
        }
        Approval::View => false,
        Approval::Control => true,
    };
    let tools = tools && asked.tools;
    let clipboard = clipboard && asked.clipboard;
    if asked.pair {
        // A failed save still lets this session in; it only means the next
        // one asks again.
        let saved = Access::load(access_path).and_then(|mut access| {
            access.trust(peer, name, control)?;
            access.allow_tools(peer, tools);
            access.allow_clipboard(peer, clipboard);
            access.save(access_path)
        });
        if let Err(error) = saved {
            let _ = notices
                .send(Notice::Status(format!("Could not pair {name}: {error:#}")))
                .await;
        }
    }
    Decision::Grant(Granted::asked(control, tools, clipboard))
}

/// Let a helper in, and with what, or say why not. A paired helper gets
/// what its own entry says. A helper with the right password gets exactly
/// what the person ticked for the password, or, until they have chosen,
/// viewing and control alone, as the password always gave.
async fn authorize(
    access: &Access,
    peer: &str,
    password: Option<&str>,
    throttle: &tokio::sync::Mutex<Throttle>,
) -> Decision {
    use Decision::{Ask, Grant, Refuse};
    if !access.enabled {
        return Refuse("Unattended access is switched off on that computer".into());
    }
    if let Some(helper) = access.helper(peer) {
        return Grant(Granted {
            permissions: helper.permissions(),
            by_password: false,
        });
    }
    let password_grants = access.password_grants();
    match password {
        Some(password) if access.has_password() => {
            // One password at a time, as when knocks were read one by one:
            // a burst of guesses all counts before the next is tried.
            let mut throttle = throttle.lock().await;
            if throttle.locked() {
                return Refuse(
                    "Too many wrong passwords. Password access to that computer is paused for 15 minutes"
                        .into(),
                );
            }
            let access = access.clone();
            let password = password.to_string();
            // Argon2 is deliberately slow; keep it off the async threads.
            let matches = tokio::task::spawn_blocking(move || access.password_matches(&password))
                .await
                .unwrap_or(false);
            if matches {
                Grant(Granted {
                    permissions: password_grants,
                    by_password: true,
                })
            } else {
                throttle.failed();
                // A wrong guess costs the guesser time as well as an attempt.
                tokio::time::sleep(Duration::from_secs(1)).await;
                Refuse("Wrong password for that computer".into())
            }
        }
        // No password, or one sent to a computer that has none: whoever is
        // there decides, the same way they would for an invitation.
        _ => Ask,
    }
}

/// Wrong passwords over the last fifteen minutes, from anyone. Counted
/// across helpers because a guesser can make a new key for every attempt.
#[derive(Default)]
struct Throttle {
    failures: VecDeque<Instant>,
}
impl Throttle {
    fn prune(&mut self) {
        while self
            .failures
            .front()
            .is_some_and(|at| at.elapsed() > LOCKOUT)
        {
            self.failures.pop_front();
        }
    }
    fn locked(&mut self) -> bool {
        self.prune();
        self.failures.len() >= LOCKOUT_FAILURES
    }
    fn failed(&mut self) {
        self.prune();
        self.failures.push_back(Instant::now());
    }
}

/// Connect to an unattended machine by its ID, as the helper `key`.
/// `password` is only needed when this helper has not been paired.
pub fn connect(
    machine: String,
    name: String,
    password: Option<String>,
    key: SecretKey,
    options: HostOptions,
) -> Session {
    open(
        Dial::Text(machine),
        name,
        password,
        key,
        options,
        Abilities::default(),
    )
}
/// [`connect`] for a helper whose tools send commands and file requests,
/// such as DeskVNC's agent plane. They run only if the computer allows them
/// for this helper.
pub fn connect_with_tools(
    machine: String,
    name: String,
    password: Option<String>,
    key: SecretKey,
    options: HostOptions,
) -> Session {
    open(
        Dial::Text(machine),
        name,
        password,
        key,
        options,
        Abilities {
            tools: true,
            video: false,
            video_area: false,
            clipboard: false,
            notices: false,
            desktop: false,
            displays: false,
        },
    )
}
/// [`connect`] for a helper that says what more it can do, such as take
/// moving screens as video.
pub fn connect_with(
    machine: String,
    name: String,
    password: Option<String>,
    key: SecretKey,
    options: HostOptions,
    abilities: Abilities,
) -> Session {
    open(Dial::Text(machine), name, password, key, options, abilities)
}
/// What [`open`] dials: an address already worked out, or what the helper
/// typed, which may be an ID or an address and is resolved once the session
/// has started so a slow lookup shows as "Finding the computer".
enum Dial {
    Addr(Result<EndpointAddr>),
    Text(String),
}
impl Dial {
    /// Connect, the way [`crate::direct::plan`] says: an address straight
    /// to that address with no relay or directory, and the ID route only
    /// where the plan has it. Returns the connection and the endpoint that
    /// holds it.
    ///
    /// A mistyped target is the helper's to fix; a lookup or a dial that
    /// fails is a network that may come back, so only that is worth trying
    /// again.
    async fn reach(
        self,
        worker: &session::Worker,
        options: &HostOptions,
        key: SecretKey,
    ) -> Result<(Connection, crate::shared::Shared)> {
        use crate::direct::{DIRECT_TRY, Step};
        let text = match self {
            Self::Addr(addr) => {
                let addr = addr?;
                let endpoint = crate::shared::helper(options, key).await?;
                let connection = dial(&endpoint, addr, CONNECT_WAIT).await?;
                return Ok((connection, endpoint));
            }
            Self::Text(text) => text,
        };
        let target = target(&text)?;
        let steps = crate::direct::plan(&target, options.relay)?;
        let mut failed = None;
        for step in steps {
            let attempt = async {
                match step {
                    Step::Direct { short } => {
                        let endpoint = crate::shared::direct(options, key.clone()).await?;
                        let dialled = async {
                            let addr = crate::direct::resolve(target.clone())
                                .await
                                .map_err(session::link_lost)?;
                            dial(&endpoint, addr, CONNECT_WAIT).await
                        };
                        let connection = if short {
                            tokio::time::timeout(DIRECT_TRY, dialled)
                                .await
                                .map_err(|_| session::link_lost(anyhow!("No direct answer")))??
                        } else {
                            dialled.await?
                        };
                        Ok((connection, endpoint))
                    }
                    Step::Directory(id) => {
                        if failed.is_some() {
                            let _ = worker
                                .emit(Event::Status(
                                    "No direct answer. Trying through a relay".into(),
                                ))
                                .await;
                        }
                        let endpoint = crate::shared::helper(options, key.clone()).await?;
                        let connection =
                            dial(&endpoint, EndpointAddr::new(id), CONNECT_WAIT).await?;
                        Ok::<_, anyhow::Error>((connection, endpoint))
                    }
                }
            };
            match attempt.await {
                Ok(reached) => return Ok(reached),
                Err(error) => failed = Some(error),
            }
        }
        Err(failed.unwrap_or_else(|| anyhow!("Cannot reach the computer")))
    }
}
/// How long a helper waits for the computer to answer.
const CONNECT_WAIT: Duration = Duration::from_secs(30);
async fn dial(
    endpoint: &iroh::Endpoint,
    target: EndpointAddr,
    wait: Duration,
) -> Result<Connection> {
    tokio::time::timeout(wait, endpoint.connect(target, wire::ALPN))
        .await
        .context("The computer did not answer. It may be off, asleep, offline, or its unattended access may be switched off")
        .map_err(session::link_lost)?
        .context("Cannot reach the computer")
        .map_err(session::link_lost)
}
fn target(text: &str) -> Result<crate::direct::Target> {
    crate::direct::Target::parse(text).map_err(|error| {
        anyhow!(
            "{error}. Enter the machine ID from the computer's unattended access settings, or its address"
        )
    })
}

/// [`connect`] with a full address, for a helper that already knows where
/// the machine is, such as one on the same network, or a test.
pub fn connect_to(
    target: Result<EndpointAddr>,
    name: String,
    password: Option<String>,
    key: SecretKey,
    options: HostOptions,
) -> Session {
    open(
        Dial::Addr(target),
        name,
        password,
        key,
        options,
        Abilities::default(),
    )
}
/// [`connect_to`] for a helper whose tools send commands and file requests.
pub fn connect_to_with_tools(
    target: Result<EndpointAddr>,
    name: String,
    password: Option<String>,
    key: SecretKey,
    options: HostOptions,
) -> Session {
    open(
        Dial::Addr(target),
        name,
        password,
        key,
        options,
        Abilities {
            tools: true,
            video: false,
            video_area: false,
            clipboard: false,
            notices: false,
            desktop: false,
            displays: false,
        },
    )
}
/// [`connect_to`] for a helper that says what more it can do.
pub fn connect_to_with(
    target: Result<EndpointAddr>,
    name: String,
    password: Option<String>,
    key: SecretKey,
    options: HostOptions,
    abilities: Abilities,
) -> Session {
    open(Dial::Addr(target), name, password, key, options, abilities)
}
fn open(
    target: Dial,
    name: String,
    password: Option<String>,
    key: SecretKey,
    options: HostOptions,
    abilities: Abilities,
) -> Session {
    let (session, mut worker) = session::channels();
    tokio::spawn(async move {
        let cancel = worker.cancel_token();
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Ok(()),
            result = run_connect(&mut worker, target, name, password, key, options, abilities) => result,
        };
        cancel.cancel();
        let _ = worker.emit(Event::Finished(result)).await;
    });
    session
}
async fn run_connect(
    worker: &mut session::Worker,
    target: Dial,
    name: String,
    password: Option<String>,
    key: SecretKey,
    options: HostOptions,
    abilities: Abilities,
) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name.len() <= 80 && !name.chars().any(char::is_control),
        "Enter a helper name of at most 80 bytes"
    );
    worker
        .emit(Event::Status("Finding the computer".into()))
        .await?;
    let (connection, endpoint) = target.reach(worker, &options, key).await?;
    let result = visit(worker, connection, name, password, abilities).await;
    // A lost link is dialled again in a moment. Binding a new endpoint for
    // that and finding the relay again cost 1 to 3 seconds of the 4 to 7 it
    // took to get back to a restarted computer, so this one is kept a while.
    if result.as_ref().is_err_and(session::LinkLost::is) {
        let kept = endpoint.clone();
        tokio::spawn(async move {
            tokio::time::sleep(KEEP_ENDPOINT).await;
            drop(kept);
        });
    }
    result
}
/// How long a helper's endpoint outlives a session whose link was lost.
const KEEP_ENDPOINT: Duration = Duration::from_secs(30);
async fn visit(
    worker: &mut session::Worker,
    connection: Connection,
    name: String,
    password: Option<String>,
    abilities: Abilities,
) -> Result<()> {
    // Nothing has been asked yet, so failing here is the link failing.
    let (mut send, recv) = connection
        .open_bi()
        .await
        .map_err(|e| session::link_lost(e.into()))?;
    wire::write(
        &mut send,
        &Message::Knock {
            version: 2,
            name,
            password,
            tools: abilities.tools,
            jpeg: true,
            tiles: true,
            video: abilities.codecs(),
            clipboard: abilities.clipboard,
            notices: abilities.notices,
            desktop: abilities.desktop,
            displays: abilities.displays,
        },
    )
    .await
    .map_err(session::link_lost)?;
    let result = session::watch_session(
        worker,
        &connection,
        send,
        recv,
        session::UNATTENDED_WAIT,
        abilities.notices,
        abilities.displays,
    )
    .await;
    connection.close(0u8.into(), b"Session ended");
    result
}

struct Closing(iroh::Endpoint, Arc<tokio::sync::Semaphore>);
impl Drop for Closing {
    fn drop(&mut self) {
        let endpoint = self.0.clone();
        let seats = self.1.clone();
        tokio::spawn(async move {
            // Closing the endpoint closes every connection as a plain end,
            // which would beat the sessions telling their helpers the
            // computer went away. Wait for them, but not forever.
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                seats.acquire_many(MAX_HELPERS as u32),
            )
            .await;
            endpoint.close().await
        });
    }
}

/// Write a file only its owner can read, replacing any old one whole.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("The settings path has no folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("Cannot create {}", dir.display()))?;
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&tmp)
            .with_context(|| format!("Cannot write {}", tmp.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("Cannot replace {}", path.display()))?;
    Ok(())
}
fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Reject anything but the expected machine, so a helper is never let into
/// the wrong computer by a confused address.
pub fn validate_target(text: &str) -> Result<()> {
    target(text).map(|_| ())
}
/// Accept only a machine ID, for places that must not take an address.
pub fn validate_machine_id(text: &str) -> Result<()> {
    if EndpointId::from_str(text.trim()).is_err() {
        bail!("That is not a machine ID");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeping_answering_after_sign_in_is_on_unless_turned_off() {
        let old: Access = serde_json::from_str(r#"{"enabled":true,"helpers":[]}"#).unwrap();
        assert!(old.keep_answering);
        assert!(Access::default().keep_answering);
        let off: Access = serde_json::from_str(r#"{"keep_answering":false}"#).unwrap();
        assert!(!off.keep_answering);
        let saved = serde_json::to_string(&off).unwrap();
        assert!(
            !serde_json::from_str::<Access>(&saved)
                .unwrap()
                .keep_answering
        );
    }

    #[test]
    fn listening_again_backs_off_to_a_minute() {
        let mut wait = Duration::ZERO;
        let mut waits = Vec::new();
        for _ in 0..8 {
            wait = relisten_wait(wait);
            waits.push(wait.as_secs());
        }
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[test]
    fn load_key_reads_what_was_made_and_never_makes_one() {
        let dir = std::env::temp_dir().join(format!("load-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("machine.key");
        assert!(load_key(&path).is_err());
        assert!(!path.exists());
        let made = load_or_create_key(&path).unwrap();
        assert_eq!(load_key(&path).unwrap().to_bytes(), made.to_bytes());
        #[cfg(unix)]
        {
            let linked = dir.join("linked.key");
            std::os::unix::fs::symlink(&path, &linked).unwrap();
            assert!(load_key(&linked).is_err());
        }
        std::fs::write(&path, "not hex").unwrap();
        assert!(load_key(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn helpers_saved_before_clipboard_never_read_it() {
        let saved = br#"{"enabled":true,"helpers":[{"id":"x","name":"Friend","control":true,"tools":true,"added":1}]}"#;
        let access: Access = serde_json::from_slice(saved).unwrap();
        assert!(!access.helpers[0].clipboard);
        let mut access = access;
        assert!(access.allow_clipboard("x", true));
        assert!(access.helpers[0].clipboard);
        assert!(!access.allow_clipboard("nobody", true));
        let back: Access = serde_json::from_slice(&serde_json::to_vec(&access).unwrap()).unwrap();
        assert!(back.helpers[0].clipboard);
    }

    #[tokio::test]
    async fn a_password_grants_view_and_control_until_the_person_chooses() {
        let mut access = Access {
            enabled: true,
            ..Access::default()
        };
        access.set_password(Some("correct horse battery")).unwrap();
        assert!(!access.password_chosen());
        let throttle = tokio::sync::Mutex::new(Throttle::default());
        let decision = authorize(
            &access,
            "stranger",
            Some("correct horse battery"),
            &throttle,
        )
        .await;
        assert_eq!(
            decision,
            Decision::Grant(Granted {
                permissions: Permissions::password_before(),
                by_password: true,
            })
        );
        let Decision::Grant(Granted { permissions, .. }) = decision else {
            unreachable!()
        };
        assert!(permissions.control && !permissions.tools && !permissions.clipboard);
    }

    #[tokio::test]
    async fn a_password_grants_exactly_what_was_ticked() {
        let mut access = Access {
            enabled: true,
            ..Access::default()
        };
        access.set_password(Some("correct horse battery")).unwrap();
        // Select all, tools included, as the list allows now.
        access.password_permissions = Some(Permissions::select_all());
        let throttle = tokio::sync::Mutex::new(Throttle::default());
        let got = authorize(&access, "x", Some("correct horse battery"), &throttle).await;
        assert_eq!(
            got,
            Decision::Grant(Granted {
                permissions: Permissions::select_all(),
                by_password: true,
            })
        );
        // Nothing but watching.
        access.password_permissions = Some(Permissions::none());
        let got = authorize(&access, "x", Some("correct horse battery"), &throttle).await;
        assert_eq!(
            got,
            Decision::Grant(Granted {
                permissions: Permissions::none(),
                by_password: true,
            })
        );
        // A wrong password still gets nothing.
        let got = authorize(&access, "x", Some("wrong horse battery"), &throttle).await;
        assert!(matches!(got, Decision::Refuse(_)));
    }

    #[tokio::test]
    async fn a_computer_set_up_with_0_36_16_keeps_its_pairing_and_password() {
        // The settings exactly as 0.36.16 wrote them: a password and one
        // paired helper, with no permission lists anywhere. Its password
        // hash is made the same way then and now.
        let id = SecretKey::generate().public().to_string();
        let mut hashed = Access::default();
        hashed.set_password(Some("correct horse battery")).unwrap();
        let hash = hashed.password.clone().unwrap();
        let saved = format!(
            r#"{{"enabled":true,"helpers":[{{"id":"{id}","name":"Front desk","control":true,"tools":true,"clipboard":true,"added":1765300000}}],"password":"{hash}"}}"#
        );
        let access: Access = serde_json::from_str(&saved).unwrap();
        assert!(access.enabled && access.has_password());
        // The one time notice about the password's list is due.
        assert!(!access.password_chosen());
        let throttle = tokio::sync::Mutex::new(Throttle::default());
        // The paired helper comes back without the password, with what it
        // could do before: control, tools, the clipboard, and the lock
        // screen, elevated windows and sound it was never kept from.
        let Decision::Grant(paired) = authorize(&access, &id, None, &throttle).await else {
            panic!("the paired helper was not let in");
        };
        let p = paired.permissions;
        assert!(!paired.by_password);
        assert!(p.control && p.tools && p.clipboard);
        assert!(p.secure_desktop && p.elevated && p.sound && !p.system_tools);
        // The password still works, and gives what it gave before until the
        // person opens the new list.
        let stranger = SecretKey::generate().public().to_string();
        let got = authorize(&access, &stranger, Some("correct horse battery"), &throttle).await;
        assert_eq!(
            got,
            Decision::Grant(Granted {
                permissions: Permissions::password_before(),
                by_password: true,
            })
        );
        let got = authorize(&access, &stranger, Some("wrong horse battery"), &throttle).await;
        assert!(matches!(got, Decision::Refuse(_)));
        // Saved again by this version, nothing is lost or newly chosen.
        let back: Access = serde_json::from_slice(&serde_json::to_vec(&access).unwrap()).unwrap();
        assert_eq!(back.helpers.len(), 1);
        assert_eq!(
            back.helpers[0].permissions(),
            access.helpers[0].permissions()
        );
        assert!(back.has_password() && !back.password_chosen());
    }

    #[tokio::test]
    async fn a_paired_helper_gets_its_own_list() {
        let id = SecretKey::generate().public().to_string();
        let mut access = Access {
            enabled: true,
            ..Access::default()
        };
        let mut wanted = Permissions::select_all();
        wanted.sound = false;
        wanted.system_tools = true;
        access.pair(&id, "Sam", wanted, true).unwrap();
        let helper = &access.helpers[0];
        // Pairing never carries the system account over.
        assert!(!helper.system_tools && helper.by_password && !helper.sound);
        let throttle = tokio::sync::Mutex::new(Throttle::default());
        let got = authorize(&access, &id, None, &throttle).await;
        assert_eq!(
            got,
            Decision::Grant(Granted {
                permissions: Permissions {
                    system_tools: false,
                    ..wanted
                },
                by_password: false,
            })
        );
        // Changed later, it applies to the next connection.
        assert!(access.set_helper(&id, Permissions::none()));
        assert!(!access.set_helper("nobody", Permissions::none()));
        let got = authorize(&access, &id, None, &throttle).await;
        assert_eq!(
            got,
            Decision::Grant(Granted {
                permissions: Permissions::none(),
                by_password: false,
            })
        );
    }

    #[test]
    fn settings_saved_before_permissions_keep_their_meaning() {
        let saved = br#"{"enabled":true,"helpers":[{"id":"x","name":"Friend","control":false,"tools":true,"added":1}]}"#;
        let access: Access = serde_json::from_slice(saved).unwrap();
        let helper = &access.helpers[0];
        assert!(!helper.control && helper.tools && !helper.clipboard);
        // They reached the lock screen and elevated windows before.
        assert!(helper.secure_desktop && helper.elevated && helper.sound);
        assert!(!helper.system_tools && !helper.by_password);
        // The computer allows what it allowed, the password what it gave.
        assert_eq!(access.computer, Permissions::select_all());
        assert_eq!(access.password_grants(), Permissions::password_before());
        assert!(!access.password_chosen());
        let back: Access = serde_json::from_slice(&serde_json::to_vec(&access).unwrap()).unwrap();
        assert_eq!(back.helpers[0].permissions(), helper.permissions());
    }

    #[test]
    fn listening_again_is_quick_while_the_computer_starts() {
        let mut wait = Duration::ZERO;
        let mut waits = Vec::new();
        for _ in 0..6 {
            wait = relisten_wait_since(wait, Duration::from_secs(20));
            waits.push(wait.as_secs());
        }
        assert_eq!(waits, [2, 3, 3, 3, 3, 3]);
        // Later, the usual backoff.
        assert_eq!(
            relisten_wait_since(Duration::from_secs(32), Duration::from_secs(600)),
            Duration::from_secs(60)
        );
    }

    #[test]
    fn the_relay_is_nudged_often_at_first_then_less() {
        let waits: Vec<u64> = relay_nudges().take(25).map(|d| d.as_secs()).collect();
        assert_eq!(&waits[..20], &[3; 20]);
        assert_eq!(&waits[20..], &[6, 12, 24, 30, 30]);
        // The first minute is covered every few seconds.
        assert_eq!(waits[..20].iter().sum::<u64>(), 60);
    }

    fn every() -> Permissions {
        Permissions {
            control: true,
            secure_desktop: true,
            elevated: true,
            tools: true,
            clipboard: true,
            sound: true,
            system_tools: true,
        }
    }

    #[test]
    fn the_service_copy_follows_the_sign_in_rules_until_somebody_signs_in() {
        use permissions::RunAs;
        let p = |signed_in, run_as, system_ok| {
            service_permissions(every(), every(), true, true, signed_in, run_as, system_ok)
        };
        // At the sign in screen: no clipboard, and tools only as the system
        // account where the administrator's file allows it.
        let at_login = p(false, RunAs::Person, false);
        assert!(!at_login.clipboard && !at_login.tools && at_login.control && at_login.sound);
        let system = p(false, RunAs::Person, true);
        assert!(system.tools && system.system_tools && !system.clipboard);
        // Signed in: what the app gives, tools as the person.
        let person = p(true, RunAs::Person, false);
        assert!(person.clipboard && person.tools && !person.system_tools);
        let admin = p(true, RunAs::Administrator, false);
        assert!(admin.tools && !admin.system_tools);
        // Commands as the system account keep the administrator's rule.
        let refused = p(true, RunAs::System, false);
        assert!(!refused.tools && refused.clipboard);
        let allowed = p(true, RunAs::System, true);
        assert!(allowed.tools && allowed.system_tools && allowed.clipboard);
        // The helper's own entry and the computer still narrow it.
        let narrowed = service_permissions(
            Permissions {
                tools: false,
                clipboard: false,
                ..every()
            },
            every(),
            true,
            true,
            true,
            RunAs::Person,
            false,
        );
        assert!(!narrowed.tools && !narrowed.clipboard);
    }

    struct Somebody(bool);
    impl tools::Account for Somebody {
        fn name(&self) -> String {
            if self.0 {
                "admin".into()
            } else {
                "person".into()
            }
        }
        fn home(&self) -> Result<PathBuf> {
            Ok(PathBuf::from("home"))
        }
        fn start(&self, _: &str, _: &Path, _: &[(String, String)]) -> Result<tools::Started> {
            bail!("not in this test")
        }
        fn act(&self, work: &mut dyn FnMut()) -> Result<()> {
            work();
            Ok(())
        }
    }

    #[test]
    fn requests_never_run_as_the_system_in_place_of_a_person_who_is_not_there() {
        use permissions::RunAs;
        let person = |elevated: bool| Ok(Arc::new(Somebody(elevated)) as Arc<dyn tools::Account>);
        let name = |who: Result<Option<Arc<dyn tools::Account>>>| who.map(|w| w.map(|a| a.name()));
        assert_eq!(
            name(service_who(RunAs::Person, false, true, &person)).unwrap(),
            Some("person".into())
        );
        assert_eq!(
            name(service_who(RunAs::Administrator, false, true, &person)).unwrap(),
            Some("admin".into())
        );
        // Nobody signed in: only a helper the administrator's file allows
        // runs, as the system account; everyone else is told to wait.
        assert!(service_who(RunAs::Person, false, false, &person).is_err());
        assert_eq!(
            name(service_who(RunAs::Person, true, false, &person)).unwrap(),
            None
        );
        // Set to the system account: the administrator's rule.
        assert!(service_who(RunAs::System, false, true, &person).is_err());
        assert_eq!(
            name(service_who(RunAs::System, true, true, &person)).unwrap(),
            None
        );
        // The person's token is not there: an error, never the system.
        let gone = |_: bool| -> Result<Arc<dyn tools::Account>> { bail!("signed out") };
        assert!(service_who(RunAs::Person, true, true, &gone).is_err());
    }

    #[test]
    fn a_lost_relay_is_registered_again_within_seconds() {
        let start = Instant::now();
        let mut since = None;
        assert!(!relay_lost(true, &mut since, start));
        assert!(!relay_lost(false, &mut since, start));
        assert!(!relay_lost(
            false,
            &mut since,
            start + Duration::from_secs(3)
        ));
        assert!(relay_lost(false, &mut since, start + RELAY_LOST));
        // Back: counted again from the next loss.
        assert!(!relay_lost(
            true,
            &mut since,
            start + Duration::from_secs(7)
        ));
        assert!(!relay_lost(
            false,
            &mut since,
            start + Duration::from_secs(8)
        ));
    }
}
