//! Which password managers a person has added, and the rules every use of
//! one goes through.
//!
//! The [`catalog`] is every provider this build ships, as static data. It
//! starts nothing. The [`ProviderRegistry`] holds only the providers this
//! person added, each built from its [`ProviderConfig`], and refuses a call
//! for any other one with [`Error::ProviderNotEnabled`] before a process
//! starts.
//!
//! What was added, how (the program, pinned to an absolute path when it was
//! added) and which items were approved for which hosts is one record in the
//! [`CredentialStore`] ([`PROVIDERS_RECORD`]): the keychain, or the
//! encrypted file. Never the SQLite `settings` table, which the webview can
//! write through `set_app_setting`; a compromised webview must not be able to
//! add a provider, point one at a program of its choosing, or approve an item
//! for a host. While the store is locked, or when the record is missing, no
//! provider is enabled.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use parking_lot::Mutex;
use remote_core::ProtocolKind;

use super::bitwarden;
use super::{
    address_key, bare_address, rank_near, same_host, ProviderStatus, SecretProvider, UnlockInput,
    UnlockPrompt, VaultItem, VaultLogin, VaultNear, VaultRef, VaultTarget,
};
use crate::{CredentialStore, Error, Result};

/// The name of the [`CredentialStore`] record that holds the enabled
/// providers, their configs and the approved bindings.
pub const PROVIDERS_RECORD: &str = "credential-providers";

/// The record's format. A record written by a newer build is read, and never
/// written over.
const RECORD_VERSION: u32 = 1;

/// How long an unlocked provider may go unused before [`ProviderRegistry::tick`]
/// locks it, unless its config says otherwise.
pub const DEFAULT_IDLE_LOCK_MINUTES: u32 = 15;

/// The longest idle time a config may ask for: a day.
pub const MAX_IDLE_LOCK_MINUTES: u32 = 24 * 60;

/// How often the shell calls [`ProviderRegistry::tick`].
pub const TICK_INTERVAL: Duration = Duration::from_secs(30);

/// How much later than [`TICK_INTERVAL`] a tick may come before it is taken
/// as the computer having slept (or the clock having been set), which locks
/// every provider.
pub const CLOCK_JUMP_SLACK: Duration = Duration::from_secs(60);

/// The most approved bindings kept. Far more than anybody approves by hand;
/// it bounds a record somebody fills by script.
const MAX_BINDINGS: usize = 2000;

/// One provider this build ships.
pub struct CatalogEntry {
    /// The id a [`VaultRef`] stores and [`SecretProvider::id`] returns.
    pub id: &'static str,
    /// The name people know it by.
    pub name: &'static str,
    /// Builds the provider from the config the person added. Must not start
    /// anything: no process, no socket, no file.
    pub construct: fn(&ProviderConfig) -> Arc<dyn SecretProvider>,
    /// Whether `item_id` is exactly an id of this provider's items, checked
    /// before a credential naming it is saved and before it is fetched.
    pub valid_item_id: fn(&str) -> bool,
    /// Where its program usually is on this computer, as a suggestion for
    /// the add dialog. Looks at files only, runs nothing. Never used to run
    /// anything: only the pinned [`ProviderConfig::program`] is run.
    pub detect_program: fn() -> Option<PathBuf>,
}

static CATALOG: [CatalogEntry; 1] = [CatalogEntry {
    id: bitwarden::ID,
    name: bitwarden::NAME,
    construct: bitwarden::construct,
    valid_item_id: bitwarden::valid_item_id,
    detect_program: bitwarden::detect_program,
}];

/// Every provider this build ships, in the order they are listed.
pub fn catalog() -> &'static [CatalogEntry] {
    &CATALOG
}

/// The catalog entry for `id`.
pub fn catalog_entry(id: &str) -> Option<&'static CatalogEntry> {
    CATALOG.iter().find(|entry| entry.id == id)
}

/// A catalog entry, as the add dialog lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogInfo {
    pub id: String,
    pub name: String,
    /// Whether this person has added it.
    pub enabled: bool,
}

/// How one added provider is set up. Written only by
/// [`ProviderRegistry::add`], into the protected record.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    /// A [`CatalogEntry::id`].
    pub id: String,
    /// The program to run, an absolute path, pinned when the provider was
    /// added. Nothing searches `PATH` at run time.
    pub program: PathBuf,
    /// Minutes unused before the provider is locked again.
    #[serde(default = "default_idle_lock_minutes")]
    pub idle_lock_minutes: u32,
}

fn default_idle_lock_minutes() -> u32 {
    DEFAULT_IDLE_LOCK_MINUTES
}

impl ProviderConfig {
    /// A config with the default idle time.
    pub fn new(id: impl Into<String>, program: impl Into<PathBuf>) -> Self {
        Self {
            id: id.into(),
            program: program.into(),
            idle_lock_minutes: DEFAULT_IDLE_LOCK_MINUTES,
        }
    }
}

/// One added provider, as Preferences lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnabledProvider {
    pub id: String,
    pub name: String,
    pub program: PathBuf,
    pub idle_lock_minutes: u32,
}

/// A machine a connect goes through on its way to the dialed host, which
/// decides where the dialed address and port land: an SSH tunnel's gateway,
/// or an RD Gateway that is offered the vault login.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Via {
    pub address: String,
    pub port: u16,
}

impl Via {
    pub fn new(address: impl Into<String>, port: u16) -> Self {
        Self {
            address: address.into(),
            port,
        }
    }

    /// The same gateway in [`address_key`] form.
    fn key(&self) -> Self {
        Self {
            address: address_key(&self.address),
            port: self.port,
        }
    }
}

/// Who a connect is for. Only a connect a person started counts as a use
/// that keeps a provider unlocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// A person clicked connect.
    Person,
    /// An agent, or the shell on its own (an automatic reconnect).
    Agent,
}

/// A vault item the person approved for one host and port, for an item whose
/// own URIs do not name that host, or for any connect that goes through a
/// gateway. Not a secret.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovedBinding {
    pub provider: String,
    pub item_id: String,
    /// In [`address_key`] form: lower case, no brackets, no trailing dot, an
    /// IP address in its canonical spelling.
    pub address: String,
    pub port: u16,
    /// The gateway the approval was given through, in [`address_key`] form.
    /// `None` is a direct connect. An approval through one gateway never
    /// covers a direct connect or another gateway, and the reverse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<Via>,
}

impl ApprovedBinding {
    fn new(provider: &str, item_id: &str, address: &str, port: u16, via: Option<&Via>) -> Self {
        Self {
            provider: provider.to_string(),
            item_id: item_id.to_string(),
            address: address_key(address),
            port,
            via: via.map(Via::key),
        }
    }
}

/// The protected record, as stored.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct ProvidersRecord {
    #[serde(default)]
    v: u32,
    #[serde(default)]
    providers: Vec<ProviderConfig>,
    #[serde(default)]
    bindings: Vec<ApprovedBinding>,
}

/// The machine a connect is about to dial: the address and port it will
/// actually open a connection to, after any default port is filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialed {
    pub address: String,
    pub port: u16,
    pub protocol: ProtocolKind,
    /// The gateway the connect goes through, when it does: the machine that
    /// decides where `address` and `port` land. With one set, the item's
    /// URIs never match on their own; only an approval that names this very
    /// gateway signs in.
    pub via: Option<Via>,
}

impl Dialed {
    /// Whether `address` and `port` are the machine this connect dialed: the
    /// same host by the rule the item's URIs are matched with (case, a
    /// trailing dot, IPv6 spelling; no short name folding) and the same port.
    #[must_use]
    pub fn is_same_machine(&self, address: &str, port: u16) -> bool {
        port == self.port && same_host(&self.address, address)
    }
}

/// What [`ProviderRegistry::resolve_for_host`] decided.
#[derive(Debug)]
pub enum Resolution {
    /// The item may sign in to the dialed host: here is its login.
    Login(VaultLogin),
    /// The item's URIs do not name the dialed host and nobody approved it
    /// for it. The login was fetched to read the item's URIs and has been
    /// wiped; nothing here is secret. The shell asks the person, outside the
    /// webview, and calls [`ProviderRegistry::approve_binding`] only on a yes.
    NeedsApproval {
        provider: String,
        item_id: String,
        item_name: String,
        username: Option<String>,
        address: String,
        port: u16,
        /// The gateway the connect goes through, for the question to name.
        via: Option<Via>,
    },
}

/// Where the registry reads the time. A trait so the tests can move it.
pub trait Clock: Send + Sync {
    fn now(&self) -> SystemTime;
}

/// The wall clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// Builds an added provider. The default calls the entry's
/// [`CatalogEntry::construct`]; the tests build one around a fake program.
pub type ProviderFactory =
    Box<dyn Fn(&'static CatalogEntry, &ProviderConfig) -> Arc<dyn SecretProvider> + Send + Sync>;

struct Enabled {
    entry: &'static CatalogEntry,
    config: ProviderConfig,
    provider: Arc<dyn SecretProvider>,
    /// When it was last unlocked or used to search or sign in.
    last_used: SystemTime,
    /// Unlocked through [`ProviderRegistry::unlock`] and not locked since,
    /// so a tick that locks it has something to announce.
    unlocked: bool,
}

#[derive(Default)]
struct State {
    enabled: Vec<Enabled>,
    last_tick: Option<SystemTime>,
}

/// The providers this person has added. Empty until [`ProviderRegistry::load`]
/// finds some in the protected record.
pub struct ProviderRegistry {
    clock: Arc<dyn Clock>,
    factory: ProviderFactory,
    state: Mutex<State>,
    /// Held across every read, change and write of the protected record, so
    /// two changes at once cannot drop each other's.
    record: Mutex<()>,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderRegistry {
    /// An empty registry on the wall clock.
    pub fn new() -> Self {
        Self::with_parts(
            Arc::new(SystemClock),
            Box::new(|entry, config| (entry.construct)(config)),
        )
    }

    /// An empty registry with its clock and the way it builds providers
    /// given, for tests.
    pub fn with_parts(clock: Arc<dyn Clock>, factory: ProviderFactory) -> Self {
        Self {
            clock,
            factory,
            state: Mutex::new(State::default()),
            record: Mutex::new(()),
        }
    }

    /// Read which providers are added from the protected record.
    ///
    /// A locked store or a missing record means none, and that is not an
    /// error. Any other failure (a damaged record, a keychain error) also
    /// leaves none enabled, and is returned so it can be logged. A provider
    /// that was enabled and still is with the same config keeps its session;
    /// every other one is locked and dropped.
    pub fn load(&self, creds: &CredentialStore) -> Result<()> {
        // Held while the record is read and applied, so an add written
        // meanwhile (the person adds one the moment the store unlocks, while
        // the shell reloads) is either in what this reads or applied after
        // it, never dropped by a read from before it.
        let _record = self.record.lock();
        let (configs, outcome) = match read_record(creds) {
            Ok(record) => (record.providers, Ok(())),
            Err(Error::Locked) => (Vec::new(), Ok(())),
            Err(e) => (Vec::new(), Err(e)),
        };
        let now = self.clock.now();
        let mut state = self.state.lock();
        let mut previous = std::mem::take(&mut state.enabled);
        for config in configs {
            if state.enabled.iter().any(|e| e.config.id == config.id) {
                continue;
            }
            let entry = match check_config(&config) {
                Ok(entry) => entry,
                Err(e) => {
                    tracing::warn!(provider = %config.id, "an added password manager is not usable: {e}");
                    continue;
                }
            };
            let kept = previous
                .iter()
                .position(|e| e.config == config)
                .map(|at| previous.swap_remove(at));
            state.enabled.push(kept.unwrap_or_else(|| Enabled {
                entry,
                provider: (self.factory)(entry, &config),
                config,
                last_used: now,
                unlocked: false,
            }));
        }
        drop(state);
        for gone in previous {
            gone.provider.lock();
        }
        outcome
    }

    /// Every provider this build ships, and whether each is added.
    pub fn catalog(&self) -> Vec<CatalogInfo> {
        let state = self.state.lock();
        catalog()
            .iter()
            .map(|entry| CatalogInfo {
                id: entry.id.to_string(),
                name: entry.name.to_string(),
                enabled: state.enabled.iter().any(|e| e.entry.id == entry.id),
            })
            .collect()
    }

    /// Where `id`'s program usually is, for the add dialog to suggest. Looks
    /// at files only. The person confirms or changes it, and
    /// [`ProviderRegistry::add`] pins what they chose.
    pub fn detect_program(&self, id: &str) -> Result<Option<PathBuf>> {
        let entry = catalog_entry(id).ok_or_else(|| Error::UnknownProvider(id.to_string()))?;
        Ok((entry.detect_program)())
    }

    /// The added providers, in catalog order.
    pub fn enabled(&self) -> Vec<EnabledProvider> {
        let state = self.state.lock();
        catalog()
            .iter()
            .filter_map(|entry| state.enabled.iter().find(|e| e.entry.id == entry.id))
            .map(|e| EnabledProvider {
                id: e.entry.id.to_string(),
                name: e.entry.name.to_string(),
                program: e.config.program.clone(),
                idle_lock_minutes: e.config.idle_lock_minutes,
            })
            .collect()
    }

    /// Add a provider, or change the config of one already added.
    ///
    /// The id must be in the catalog, the program an absolute path to a file
    /// that exists, and the idle time 1 to [`MAX_IDLE_LOCK_MINUTES`] minutes.
    /// The record is written first; only then is the provider enabled here.
    /// Changing an added provider's config locks it. Runs nothing.
    pub fn add(&self, config: ProviderConfig, creds: &CredentialStore) -> Result<()> {
        let entry = check_config(&config)?;
        {
            let _record = self.record.lock();
            let mut record = read_for_write(creds)?;
            record.providers.retain(|p| p.id != config.id);
            record.providers.push(config.clone());
            write_record(creds, &record)?;
        }

        let now = self.clock.now();
        let mut state = self.state.lock();
        if state
            .enabled
            .iter()
            .any(|e| e.entry.id == entry.id && e.config == config)
        {
            return Ok(());
        }
        let replaced = state
            .enabled
            .iter()
            .position(|e| e.entry.id == entry.id)
            .map(|at| state.enabled.remove(at));
        state.enabled.push(Enabled {
            entry,
            provider: (self.factory)(entry, &config),
            config,
            last_used: now,
            unlocked: false,
        });
        drop(state);
        if let Some(old) = replaced {
            old.provider.lock();
        }
        Ok(())
    }

    /// Remove a provider: lock it, then delete its config and every binding
    /// approved for its items from the record.
    ///
    /// Saved credentials that name one of its items are not changed. Each
    /// keeps its [`VaultRef`] and fails at connect with
    /// [`Error::ProviderNotEnabled`], never falling back to a password
    /// DeskVNC keeps, until the provider is added again or the credential is
    /// edited. Removing one that is not added is not an error.
    pub fn remove(&self, id: &str, creds: &CredentialStore) -> Result<()> {
        let entry = catalog_entry(id).ok_or_else(|| Error::UnknownProvider(id.to_string()))?;
        // Locked first, so a record that cannot be written still leaves the
        // vault closed.
        let removed = {
            let mut state = self.state.lock();
            state
                .enabled
                .iter()
                .position(|e| e.entry.id == entry.id)
                .map(|at| state.enabled.remove(at))
        };
        if let Some(removed) = &removed {
            removed.provider.lock();
        }
        let _record = self.record.lock();
        let mut record = read_for_write(creds)?;
        record.providers.retain(|p| p.id != entry.id);
        record.bindings.retain(|b| b.provider != entry.id);
        write_record(creds, &record)
    }

    /// The added provider `id`. [`Error::UnknownProvider`] for an id this
    /// build does not ship, [`Error::ProviderNotEnabled`] for one that is not
    /// added. Either way nothing has started.
    pub fn get(&self, id: &str) -> Result<Arc<dyn SecretProvider>> {
        let entry = catalog_entry(id).ok_or_else(|| Error::UnknownProvider(id.to_string()))?;
        self.state
            .lock()
            .enabled
            .iter()
            .find(|e| e.entry.id == entry.id)
            .map(|e| e.provider.clone())
            .ok_or_else(|| Error::ProviderNotEnabled {
                provider: entry.name.to_string(),
            })
    }

    /// `id`'s state. Runs the provider's program; never call it for a list
    /// of the catalog, only for added providers.
    pub fn status(&self, id: &str) -> Result<ProviderStatus> {
        Ok(self.get(id)?.status())
    }

    /// The boxes `id`'s unlock dialog shows.
    pub fn unlock_prompt(&self, id: &str) -> Result<UnlockPrompt> {
        Ok(self.get(id)?.unlock_prompt())
    }

    /// Unlock `id` with what was typed, and start its idle time.
    pub fn unlock(&self, id: &str, input: &UnlockInput) -> Result<()> {
        self.get(id)?.unlock(input)?;
        self.touch(id, Some(true));
        Ok(())
    }

    /// Lock `id`.
    pub fn lock(&self, id: &str) -> Result<()> {
        self.get(id)?.lock();
        self.touch_flag(id, false);
        Ok(())
    }

    /// Lock every added provider.
    pub fn lock_all(&self) {
        let providers: Vec<Arc<dyn SecretProvider>> = {
            let mut state = self.state.lock();
            state
                .enabled
                .iter_mut()
                .map(|e| {
                    e.unlocked = false;
                    e.provider.clone()
                })
                .collect()
        };
        for provider in providers {
            provider.lock();
        }
    }

    /// Logins in `id` for the picker, never a password, at most
    /// [`super::MAX_RESULTS`].
    ///
    /// With a `near` host (the one being edited) its logins come first and
    /// are marked. With no text typed and a `near` host, the host's address
    /// is searched and only its logins are returned. With neither, nothing
    /// is searched and nothing starts.
    pub fn search(&self, id: &str, query: &str, near: Option<VaultNear>) -> Result<Vec<VaultItem>> {
        let provider = self.get(id)?;
        let near = near.and_then(|n| {
            // `srv.example.` names the same machine as a login for
            // `srv.example`, as ranking says, but a password manager's text
            // search would not find one from the other.
            let address = bare_address(&n.address).trim_end_matches('.').trim();
            (!address.is_empty()).then(|| VaultNear {
                address: address.to_string(),
                port: n.port,
            })
        });
        let found = if !query.trim().is_empty() {
            rank_near(provider.search(query)?, near.as_ref(), false)
        } else if let Some(n) = near {
            rank_near(provider.search(&n.address)?, Some(&n), true)
        } else {
            return Ok(Vec::new());
        };
        // Not a use that keeps the provider unlocked: the webview can search
        // whenever it likes, and must not hold a vault open by doing so.
        Ok(found)
    }

    /// Whether the item `item` names may sign in to `dialed`, and its login
    /// when it may.
    ///
    /// It may when one of the item's own login URIs names the dialed host
    /// (compared by [`address_key`]; a URI that names a port must name the
    /// dialed one) and the connect goes through no gateway, or when the
    /// person approved exactly this provider, item, address, port and
    /// gateway before ([`ProviderRegistry::approve_binding`]). Otherwise the
    /// answer is [`Resolution::NeedsApproval`], which carries no password.
    ///
    /// `who` says whether a person started this connect. Only theirs counts
    /// as a use that restarts the idle time.
    ///
    /// Errors fail the connect. In particular a provider that is not added
    /// (or was removed) is [`Error::ProviderNotEnabled`], and the caller
    /// must not fall back to any password DeskVNC keeps.
    pub fn resolve_for_host(
        &self,
        item: &VaultRef,
        dialed: &Dialed,
        who: Who,
        creds: &CredentialStore,
    ) -> Result<Resolution> {
        let entry = catalog_entry(&item.provider)
            .ok_or_else(|| Error::UnknownProvider(item.provider.clone()))?;
        let provider = self.get(entry.id)?;
        if !(entry.valid_item_id)(&item.item_id) {
            return Err(not_an_item_id(entry));
        }
        check_dial(&dialed.address, dialed.port)?;
        if let Some(via) = &dialed.via {
            check_dial(&via.address, via.port)?;
        }
        let address = bare_address(&dialed.address);
        let login = provider.login(&item.item_id)?;
        if who == Who::Person {
            self.touch(entry.id, None);
        }
        // Through a gateway the URIs mean nothing: the gateway decides where
        // the address and port land, so only an approval that names it will
        // do.
        if dialed.via.is_none()
            && login
                .targets
                .iter()
                .any(|t| target_names(t, address, dialed.port))
        {
            return Ok(Resolution::Login(login));
        }
        let wanted = ApprovedBinding::new(
            entry.id,
            &item.item_id,
            address,
            dialed.port,
            dialed.via.as_ref(),
        );
        let approved = match read_record(creds) {
            Ok(record) => record.bindings.contains(&wanted),
            Err(e) => {
                tracing::warn!("approved password manager bindings could not be read: {e}");
                false
            }
        };
        if approved {
            return Ok(Resolution::Login(login));
        }
        Ok(Resolution::NeedsApproval {
            provider: entry.id.to_string(),
            item_id: item.item_id.clone(),
            item_name: login.name.clone(),
            username: login.username.clone(),
            address: address.to_string(),
            port: dialed.port,
            via: dialed.via.as_ref().map(|v| Via {
                address: bare_address(&v.address).to_string(),
                port: v.port,
            }),
        })
    }

    /// Remember that the person approved `item_id` of `provider` for
    /// `address` and `port`, through `via` when the connect goes through a
    /// gateway, in the protected record.
    ///
    /// Call this only after the person said yes to a question the webview
    /// cannot answer for them (a native dialog the shell shows, naming the
    /// gateway too), never because a webview or an agent asked.
    pub fn approve_binding(
        &self,
        provider: &str,
        item_id: &str,
        address: &str,
        port: u16,
        via: Option<&Via>,
        creds: &CredentialStore,
    ) -> Result<()> {
        let entry =
            catalog_entry(provider).ok_or_else(|| Error::UnknownProvider(provider.to_string()))?;
        self.get(entry.id)?;
        if !(entry.valid_item_id)(item_id) {
            return Err(not_an_item_id(entry));
        }
        check_dial(address, port)?;
        if let Some(via) = via {
            check_dial(&via.address, via.port)?;
        }
        let binding = ApprovedBinding::new(entry.id, item_id, address, port, via);
        let _record = self.record.lock();
        let mut record = read_for_write(creds)?;
        if record.bindings.contains(&binding) {
            return Ok(());
        }
        if record.bindings.len() >= MAX_BINDINGS {
            return Err(Error::InvalidData(
                "too many approved password manager items; remove some first".into(),
            ));
        }
        record.bindings.push(binding);
        write_record(creds, &record)
    }

    /// Every approval, for Preferences to list.
    pub fn bindings(&self, creds: &CredentialStore) -> Result<Vec<ApprovedBinding>> {
        match read_record(creds) {
            Ok(record) => Ok(record.bindings),
            Err(Error::Locked) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// Forget one approval. Forgetting one that is not there is not an error.
    pub fn revoke_binding(&self, binding: &ApprovedBinding, creds: &CredentialStore) -> Result<()> {
        let wanted = ApprovedBinding::new(
            &binding.provider,
            &binding.item_id,
            &binding.address,
            binding.port,
            binding.via.as_ref(),
        );
        let _record = self.record.lock();
        let mut record = read_for_write(creds)?;
        let before = record.bindings.len();
        record.bindings.retain(|b| *b != wanted);
        if record.bindings.len() == before {
            return Ok(());
        }
        write_record(creds, &record)
    }

    /// Lock what has been idle too long, and everything when the clock
    /// jumped. The shell calls this every [`TICK_INTERVAL`] with the wall
    /// clock's time.
    ///
    /// A tick that comes more than [`CLOCK_JUMP_SLACK`] later than
    /// [`TICK_INTERVAL`] after the last one, or earlier than it, means the
    /// computer slept or the clock was set, and every provider is locked.
    /// Returns the ids of providers that were unlocked here and are locked
    /// now, for the shell to announce.
    pub fn tick(&self, now: SystemTime) -> Vec<String> {
        let mut state = self.state.lock();
        let jumped = match state.last_tick {
            Some(last) => match now.duration_since(last) {
                Ok(gap) => gap > TICK_INTERVAL + CLOCK_JUMP_SLACK,
                Err(_) => true,
            },
            None => false,
        };
        state.last_tick = Some(now);
        let mut to_lock = Vec::new();
        let mut announced = Vec::new();
        for e in state.enabled.iter_mut() {
            let limit = Duration::from_secs(u64::from(e.config.idle_lock_minutes) * 60);
            let idle = match now.duration_since(e.last_used) {
                Ok(idle) => idle > limit,
                // Last used "after" now: the clock went back.
                Err(_) => true,
            };
            if jumped || idle {
                if e.unlocked {
                    announced.push(e.entry.id.to_string());
                }
                e.unlocked = false;
                to_lock.push(e.provider.clone());
            }
        }
        drop(state);
        for provider in to_lock {
            provider.lock();
        }
        announced
    }

    /// Note a use of `id` now, and set its unlocked flag when `unlocked` says.
    fn touch(&self, id: &str, unlocked: Option<bool>) {
        let now = self.clock.now();
        let mut state = self.state.lock();
        if let Some(e) = state.enabled.iter_mut().find(|e| e.entry.id == id) {
            e.last_used = now;
            if let Some(unlocked) = unlocked {
                e.unlocked = unlocked;
            }
        }
    }

    fn touch_flag(&self, id: &str, unlocked: bool) {
        let mut state = self.state.lock();
        if let Some(e) = state.enabled.iter_mut().find(|e| e.entry.id == id) {
            e.unlocked = unlocked;
        }
    }
}

/// Whether the URI target `t` names `address` and `port`. A URI with no port
/// names every port of its host.
fn target_names(t: &VaultTarget, address: &str, port: u16) -> bool {
    same_host(&t.address, address) && t.port.is_none_or(|p| p == port)
}

/// Refuse an address that is empty, or has whitespace or control characters
/// anywhere in it, and a port of zero. Such an address could not be dialed
/// as written, and would print oddly in the approval dialog.
fn check_dial(address: &str, port: u16) -> Result<()> {
    if address.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Error::InvalidData(
            "a password manager item is not used for an address with spaces or control characters in it"
                .into(),
        ));
    }
    if address_key(address).is_empty() || port == 0 {
        return Err(Error::InvalidData(
            "a password manager item needs the address and port being dialed".into(),
        ));
    }
    Ok(())
}

fn not_an_item_id(entry: &CatalogEntry) -> Error {
    Error::Provider {
        provider: entry.name.to_string(),
        message: format!("that is not a {} item id", entry.name),
    }
}

/// The catalog entry `config` is for, when the config is one DeskVNC will
/// run.
fn check_config(config: &ProviderConfig) -> Result<&'static CatalogEntry> {
    let entry =
        catalog_entry(&config.id).ok_or_else(|| Error::UnknownProvider(config.id.clone()))?;
    let program: &Path = &config.program;
    if !program.is_absolute() {
        return Err(Error::InvalidData(format!(
            "the program for {} must be a full path",
            entry.name
        )));
    }
    if !program.is_file() {
        return Err(Error::InvalidData(format!(
            "the program for {} is not at {}",
            entry.name,
            program.display()
        )));
    }
    if config.idle_lock_minutes == 0 || config.idle_lock_minutes > MAX_IDLE_LOCK_MINUTES {
        return Err(Error::InvalidData(format!(
            "lock after 1 to {MAX_IDLE_LOCK_MINUTES} minutes unused"
        )));
    }
    Ok(entry)
}

/// The record, or an empty one when there is none. [`Error::Locked`] while
/// the store is locked.
fn read_record(creds: &CredentialStore) -> Result<ProvidersRecord> {
    let Some(text) = creds.load_record(PROVIDERS_RECORD)? else {
        return Ok(ProvidersRecord::default());
    };
    serde_json::from_str(&text).map_err(|e| {
        Error::InvalidData(format!(
            "the password manager record could not be read: {e}"
        ))
    })
}

/// The record to change and write back. A damaged one is started over (its
/// providers are already not enabled), with a warning. One written by a
/// newer build is refused, so this build does not drop what it cannot read.
fn read_for_write(creds: &CredentialStore) -> Result<ProvidersRecord> {
    let record = match read_record(creds) {
        Ok(record) => record,
        Err(Error::InvalidData(message)) => {
            tracing::warn!("{message}; starting it over");
            ProvidersRecord::default()
        }
        Err(e) => return Err(e),
    };
    if record.v > RECORD_VERSION {
        return Err(Error::InvalidData(
            "password managers were set up by a newer version of DeskVNC; change them there".into(),
        ));
    }
    Ok(record)
}

fn write_record(creds: &CredentialStore, record: &ProvidersRecord) -> Result<()> {
    let record = ProvidersRecord {
        v: RECORD_VERSION,
        providers: record.providers.clone(),
        bindings: record.bindings.clone(),
    };
    let text = zeroize::Zeroizing::new(serde_json::to_string(&record)?);
    creds.save_record(PROVIDERS_RECORD, &text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BwOutput, BwRunner};
    use std::collections::HashMap;
    use zeroize::Zeroizing;

    const ITEM: &str = "0e9a1c2e-1111-4222-8333-444455556666";
    const OTHER_ITEM: &str = "7d1b0a3f-2222-4333-9444-555566667777";

    /// A clock the test moves by hand.
    struct TestClock(Mutex<SystemTime>);

    impl Clock for TestClock {
        fn now(&self) -> SystemTime {
            *self.0.lock()
        }
    }

    impl TestClock {
        fn advance(&self, by: Duration) {
            let mut now = self.0.lock();
            *now += by;
        }
    }

    /// A `bw` that answers from a closure and counts every run.
    struct FakeBw {
        runs: Arc<Mutex<Vec<Vec<String>>>>,
        uris: Arc<Mutex<Vec<String>>>,
    }

    impl BwRunner for FakeBw {
        fn run(&self, args: &[&str], _env: &[(&str, &str)]) -> std::io::Result<BwOutput> {
            self.runs
                .lock()
                .push(args.iter().map(|a| a.to_string()).collect());
            let stdout = match args[0] {
                "unlock" => "session-key".to_string(),
                "sync" => String::new(),
                "status" => r#"{"status":"locked"}"#.to_string(),
                "list" => "[]".to_string(),
                "get" => {
                    let uris: Vec<String> = self
                        .uris
                        .lock()
                        .iter()
                        .map(|u| format!(r#"{{"uri":"{u}"}}"#))
                        .collect();
                    format!(
                        r#"{{"id":"{ITEM}","type":1,"name":"Front desk",
                            "login":{{"username":"reception","password":"hunter2","uris":[{}]}}}}"#,
                        uris.join(",")
                    )
                }
                other => panic!("unexpected bw {other}"),
            };
            Ok(BwOutput {
                success: true,
                stdout: Zeroizing::new(stdout),
                stderr: String::new(),
            })
        }
    }

    struct Rig {
        _dir: tempfile::TempDir,
        creds: CredentialStore,
        program: PathBuf,
        clock: Arc<TestClock>,
        runs: Arc<Mutex<Vec<Vec<String>>>>,
        uris: Arc<Mutex<Vec<String>>>,
        registry: ProviderRegistry,
    }

    fn start() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn rig() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let creds = CredentialStore::new_with_file_backend(dir.path().to_path_buf());
        creds.set_kdf_params_for_tests(8, 1, 1);
        creds.unlock("master").unwrap();
        let program = dir.path().join("bw");
        std::fs::write(&program, b"not run").unwrap();
        let clock = Arc::new(TestClock(Mutex::new(start())));
        let runs: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let uris: Arc<Mutex<Vec<String>>> = Arc::default();
        let registry = registry_for(&clock, &runs, &uris);
        Rig {
            _dir: dir,
            creds,
            program,
            clock,
            runs,
            uris,
            registry,
        }
    }

    fn registry_for(
        clock: &Arc<TestClock>,
        runs: &Arc<Mutex<Vec<Vec<String>>>>,
        uris: &Arc<Mutex<Vec<String>>>,
    ) -> ProviderRegistry {
        let (runs, uris) = (runs.clone(), uris.clone());
        ProviderRegistry::with_parts(
            clock.clone(),
            Box::new(move |entry, _config| {
                assert_eq!(entry.id, "bitwarden");
                Arc::new(crate::Bitwarden::with_runner(Box::new(FakeBw {
                    runs: runs.clone(),
                    uris: uris.clone(),
                })))
            }),
        )
    }

    impl Rig {
        fn add(&self) {
            self.registry
                .add(ProviderConfig::new("bitwarden", &self.program), &self.creds)
                .unwrap();
        }

        fn unlock(&self) {
            self.registry
                .unlock(
                    "bitwarden",
                    &UnlockInput::new().with("master-password", "pw"),
                )
                .unwrap();
        }

        fn ran(&self) -> usize {
            self.runs.lock().len()
        }

        /// Whether the registry counts the provider as unlocked by us. The
        /// Bitwarden tests check the session key itself.
        fn session_is_held(&self) -> bool {
            self.registry.state.lock().enabled[0].unlocked
        }
    }

    fn vault_ref() -> VaultRef {
        VaultRef {
            provider: "bitwarden".into(),
            item_id: ITEM.into(),
            item_name: Some("A name the webview chose".into()),
        }
    }

    fn dialed(address: &str, port: u16) -> Dialed {
        Dialed {
            address: address.into(),
            port,
            protocol: ProtocolKind::Rdp,
            via: None,
        }
    }

    fn dialed_via(address: &str, port: u16, gateway: &str, gateway_port: u16) -> Dialed {
        Dialed {
            via: Some(Via::new(gateway, gateway_port)),
            ..dialed(address, port)
        }
    }

    #[test]
    fn nothing_added_means_nothing_enabled_and_nothing_runs() {
        let r = rig();
        r.registry.load(&r.creds).unwrap();
        assert!(r.registry.enabled().is_empty());
        let listed = r.registry.catalog();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "bitwarden");
        assert!(!listed[0].enabled);

        for result in [
            r.registry.status("bitwarden").map(|_| ()),
            r.registry.unlock_prompt("bitwarden").map(|_| ()),
            r.registry.unlock(
                "bitwarden",
                &UnlockInput::new().with("master-password", "pw"),
            ),
            r.registry.lock("bitwarden"),
            r.registry.search("bitwarden", "desk", None).map(|_| ()),
            r.registry
                .resolve_for_host(&vault_ref(), &dialed("srv", 3389), Who::Person, &r.creds)
                .map(|_| ()),
            r.registry
                .approve_binding("bitwarden", ITEM, "srv", 3389, None, &r.creds),
        ] {
            assert!(
                matches!(result, Err(Error::ProviderNotEnabled { ref provider }) if provider == "Bitwarden"),
                "{result:?}"
            );
        }
        r.registry.lock_all();
        assert!(r.registry.tick(start()).is_empty());
        assert_eq!(r.ran(), 0, "a process started for a provider nobody added");
    }

    #[test]
    fn an_unknown_provider_is_its_own_error() {
        let r = rig();
        assert!(matches!(
            r.registry.get("keepass"),
            Err(Error::UnknownProvider(id)) if id == "keepass"
        ));
        let item = VaultRef {
            provider: "keepass".into(),
            ..vault_ref()
        };
        assert!(matches!(
            r.registry
                .resolve_for_host(&item, &dialed("srv", 3389), Who::Person, &r.creds),
            Err(Error::UnknownProvider(_))
        ));
        assert!(r
            .registry
            .add(ProviderConfig::new("keepass", &r.program), &r.creds)
            .is_err());
    }

    #[test]
    fn a_locked_store_or_a_damaged_record_enables_nothing() {
        let r = rig();
        r.add();
        r.creds.lock();
        r.registry.load(&r.creds).unwrap();
        assert!(r.registry.enabled().is_empty());

        r.creds.unlock("master").unwrap();
        r.creds.save_record(PROVIDERS_RECORD, "{not json").unwrap();
        assert!(r.registry.load(&r.creds).is_err());
        assert!(r.registry.enabled().is_empty());
        // Adding again starts the damaged record over.
        r.add();
        assert_eq!(r.registry.enabled().len(), 1);
    }

    /// Adding while the encrypted file is locked writes nothing and enables
    /// nothing. After the unlock the add goes through, and a reload (what the
    /// shell runs after every unlock) keeps what is in the record.
    #[test]
    fn an_add_while_the_store_is_locked_waits_for_the_unlock() {
        let r = rig();
        r.creds.lock();
        r.registry.load(&r.creds).unwrap();
        let config = ProviderConfig::new("bitwarden", &r.program);
        assert!(matches!(
            r.registry.add(config.clone(), &r.creds),
            Err(Error::Locked)
        ));
        assert!(r.registry.enabled().is_empty());
        assert!(matches!(
            r.registry.remove("bitwarden", &r.creds),
            Err(Error::Locked)
        ));

        r.creds.unlock("master").unwrap();
        r.registry.load(&r.creds).unwrap();
        assert!(r.registry.enabled().is_empty());
        r.registry.add(config, &r.creds).unwrap();
        r.registry.load(&r.creds).unwrap();
        assert_eq!(r.registry.enabled().len(), 1);
    }

    #[test]
    fn a_config_is_checked_before_anything_is_written() {
        let r = rig();
        for config in [
            ProviderConfig::new("bitwarden", "bw"),
            ProviderConfig::new("bitwarden", r.program.with_file_name("missing")),
            ProviderConfig {
                idle_lock_minutes: 0,
                ..ProviderConfig::new("bitwarden", &r.program)
            },
            ProviderConfig {
                idle_lock_minutes: MAX_IDLE_LOCK_MINUTES + 1,
                ..ProviderConfig::new("bitwarden", &r.program)
            },
        ] {
            assert!(
                r.registry.add(config.clone(), &r.creds).is_err(),
                "{config:?}"
            );
        }
        assert!(r.creds.load_record(PROVIDERS_RECORD).unwrap().is_none());
        assert!(r.registry.enabled().is_empty());
    }

    #[test]
    fn an_added_provider_survives_a_restart_and_runs_only_when_used() {
        let r = rig();
        r.add();
        assert_eq!(r.ran(), 0, "adding runs nothing");
        let fresh = registry_for(&r.clock, &r.runs, &r.uris);
        assert!(fresh.enabled().is_empty(), "a new registry starts empty");
        fresh.load(&r.creds).unwrap();
        assert_eq!(
            fresh.enabled(),
            [EnabledProvider {
                id: "bitwarden".into(),
                name: "Bitwarden".into(),
                program: r.program.clone(),
                idle_lock_minutes: DEFAULT_IDLE_LOCK_MINUTES,
            }]
        );
        assert!(fresh.catalog()[0].enabled);
        assert_eq!(r.ran(), 0, "loading runs nothing");
        assert!(matches!(
            fresh.unlock_prompt("bitwarden").unwrap(),
            UnlockPrompt::Fields(fields) if fields.len() == 1
        ));
        assert_eq!(r.ran(), 0);
        fresh.status("bitwarden").unwrap();
        assert_eq!(r.ran(), 1);
    }

    #[test]
    fn reloading_keeps_an_unchanged_provider_unlocked() {
        let r = rig();
        r.add();
        r.unlock();
        r.registry.load(&r.creds).unwrap();
        assert!(r.session_is_held());
    }

    #[test]
    fn the_item_signs_in_where_its_uris_say() {
        let r = rig();
        r.add();
        r.unlock();
        *r.uris.lock() = vec![
            "rdp://Srv01.Corp.Example.:3389".into(),
            "ssh://[fe80::1]".into(),
            "https://portal.example".into(),
        ];
        for (address, port) in [
            ("srv01.corp.example", 3389),
            ("SRV01.corp.example.", 3389),
            ("[FE80:0::1]", 22),
            ("fe80::1", 2222),
            ("portal.example", 5900),
        ] {
            match r
                .registry
                .resolve_for_host(&vault_ref(), &dialed(address, port), Who::Person, &r.creds)
                .unwrap()
            {
                Resolution::Login(login) => {
                    assert_eq!(login.password.as_deref(), Some("hunter2"));
                    assert_eq!(login.name, "Front desk");
                }
                other => panic!("{address}:{port} {other:?}"),
            }
        }
    }

    #[test]
    fn another_host_or_port_needs_approval_and_carries_no_password() {
        let r = rig();
        r.add();
        r.unlock();
        *r.uris.lock() = vec!["rdp://srv01.corp.example:3389".into()];
        for (address, port) in [
            ("srv01.corp.example", 3390),
            ("srv01", 3389),
            ("srv01.corp.example.evil.example", 3389),
            ("10.0.0.7", 3389),
        ] {
            let got = r
                .registry
                .resolve_for_host(&vault_ref(), &dialed(address, port), Who::Person, &r.creds)
                .unwrap();
            let shown = format!("{got:?}");
            assert!(!shown.contains("hunter2"), "{shown}");
            match got {
                Resolution::NeedsApproval {
                    provider,
                    item_id,
                    item_name,
                    username,
                    address: a,
                    port: p,
                    via,
                } => {
                    assert_eq!(via, None);
                    assert_eq!(provider, "bitwarden");
                    assert_eq!(item_id, ITEM);
                    assert_eq!(item_name, "Front desk", "the vault's name, not the row's");
                    assert_eq!(username.as_deref(), Some("reception"));
                    assert_eq!((a.as_str(), p), (address, port));
                }
                Resolution::Login(_) => panic!("{address}:{port} signed in"),
            }
        }
    }

    #[test]
    fn an_item_with_no_uris_needs_approval_everywhere() {
        let r = rig();
        r.add();
        r.unlock();
        assert!(matches!(
            r.registry
                .resolve_for_host(&vault_ref(), &dialed("srv", 3389), Who::Person, &r.creds)
                .unwrap(),
            Resolution::NeedsApproval { .. }
        ));
    }

    #[test]
    fn an_approval_is_exact_and_survives_a_restart() {
        let r = rig();
        r.add();
        r.unlock();
        r.registry
            .approve_binding("bitwarden", ITEM, "[FE80::1]", 3389, None, &r.creds)
            .unwrap();
        // The same approval twice is kept once.
        r.registry
            .approve_binding("bitwarden", ITEM, "fe80:0::1", 3389, None, &r.creds)
            .unwrap();
        assert_eq!(r.registry.bindings(&r.creds).unwrap().len(), 1);

        let fresh = registry_for(&r.clock, &r.runs, &r.uris);
        fresh.load(&r.creds).unwrap();
        fresh
            .unlock(
                "bitwarden",
                &UnlockInput::new().with("master-password", "pw"),
            )
            .unwrap();
        let resolve = |item: &VaultRef, address: &str, port: u16| {
            fresh
                .resolve_for_host(item, &dialed(address, port), Who::Person, &r.creds)
                .unwrap()
        };
        assert!(matches!(
            resolve(&vault_ref(), "fe80::1", 3389),
            Resolution::Login(_)
        ));
        assert!(matches!(
            resolve(&vault_ref(), "fe80::1", 3390),
            Resolution::NeedsApproval { .. }
        ));
        assert!(matches!(
            resolve(&vault_ref(), "fe80::2", 3389),
            Resolution::NeedsApproval { .. }
        ));
        let other = VaultRef {
            item_id: OTHER_ITEM.into(),
            ..vault_ref()
        };
        assert!(matches!(
            resolve(&other, "fe80::1", 3389),
            Resolution::NeedsApproval { .. }
        ));

        let binding = fresh.bindings(&r.creds).unwrap().remove(0);
        fresh.revoke_binding(&binding, &r.creds).unwrap();
        assert!(matches!(
            resolve(&vault_ref(), "fe80::1", 3389),
            Resolution::NeedsApproval { .. }
        ));
    }

    #[test]
    fn approvals_and_item_ids_are_checked() {
        let r = rig();
        r.add();
        for (item, address, port) in [
            ("github", "srv", 3389),
            ("--session", "srv", 3389),
            (ITEM, "  ", 3389),
            (ITEM, "srv", 0),
        ] {
            assert!(
                r.registry
                    .approve_binding("bitwarden", item, address, port, None, &r.creds)
                    .is_err(),
                "{item} {address} {port}"
            );
        }
        let bad = VaultRef {
            item_id: "github".into(),
            ..vault_ref()
        };
        assert!(r
            .registry
            .resolve_for_host(&bad, &dialed("srv", 3389), Who::Person, &r.creds)
            .is_err());
        assert!(r
            .registry
            .resolve_for_host(&vault_ref(), &dialed("", 3389), Who::Person, &r.creds)
            .is_err());
        assert_eq!(r.ran(), 0, "nothing invalid reached bw");
    }

    #[test]
    fn removing_a_provider_locks_it_and_fails_closed() {
        let r = rig();
        r.add();
        r.unlock();
        r.registry
            .approve_binding("bitwarden", ITEM, "srv", 3389, None, &r.creds)
            .unwrap();
        r.registry.remove("bitwarden", &r.creds).unwrap();
        assert!(r.registry.enabled().is_empty());
        let before = r.ran();
        assert!(matches!(
            r.registry
                .resolve_for_host(&vault_ref(), &dialed("srv", 3389), Who::Person, &r.creds),
            Err(Error::ProviderNotEnabled { .. })
        ));
        assert_eq!(r.ran(), before);

        // Gone from the record too, bindings and all, so a restart agrees.
        let fresh = registry_for(&r.clock, &r.runs, &r.uris);
        fresh.load(&r.creds).unwrap();
        assert!(fresh.enabled().is_empty());
        assert!(fresh.bindings(&r.creds).unwrap().is_empty());
        // Removing again is not an error.
        r.registry.remove("bitwarden", &r.creds).unwrap();

        // Added again, the old approval does not come back.
        r.add();
        r.unlock();
        assert!(matches!(
            r.registry
                .resolve_for_host(&vault_ref(), &dialed("srv", 3389), Who::Person, &r.creds)
                .unwrap(),
            Resolution::NeedsApproval { .. }
        ));
    }

    #[test]
    fn an_idle_provider_is_locked_by_the_tick() {
        let r = rig();
        r.add();
        r.unlock();
        let mut now = start();
        // Ticks every 30 s for 14.5 minutes: still unlocked.
        for _ in 0..29 {
            now += TICK_INTERVAL;
            r.clock.advance(TICK_INTERVAL);
            assert!(r.registry.tick(now).is_empty());
        }
        assert!(r.session_is_held());
        // A connect a person started resets the idle time.
        *r.uris.lock() = vec!["rdp://srv".into()];
        r.registry
            .resolve_for_host(&vault_ref(), &dialed("srv", 3389), Who::Person, &r.creds)
            .unwrap();
        for _ in 0..29 {
            now += TICK_INTERVAL;
            r.clock.advance(TICK_INTERVAL);
            assert!(r.registry.tick(now).is_empty());
        }
        for _ in 0..2 {
            now += TICK_INTERVAL;
            r.clock.advance(TICK_INTERVAL);
        }
        // The second tick lands past 15 minutes since the search.
        assert_eq!(r.registry.tick(now - TICK_INTERVAL), Vec::<String>::new());
        assert_eq!(r.registry.tick(now), ["bitwarden"]);
        assert!(!r.session_is_held());
        // Announced once.
        now += TICK_INTERVAL;
        assert!(r.registry.tick(now).is_empty());
    }

    #[test]
    fn a_clock_jump_locks_everything() {
        let r = rig();
        r.add();
        r.unlock();
        let now = start();
        assert!(r.registry.tick(now).is_empty());
        // A tick a few seconds late is not a jump.
        let now = now + TICK_INTERVAL + Duration::from_secs(20);
        assert!(r.registry.tick(now).is_empty());
        // Asleep for five minutes.
        let now = now + Duration::from_secs(300);
        assert_eq!(r.registry.tick(now), ["bitwarden"]);

        r.unlock();
        // The clock set back an hour.
        let back = now - Duration::from_secs(3600);
        assert_eq!(r.registry.tick(back), ["bitwarden"]);
    }

    #[test]
    fn the_record_is_one_protected_entry_and_not_a_host() {
        let r = rig();
        r.add();
        let text = r.creds.load_record(PROVIDERS_RECORD).unwrap().unwrap();
        let record: HashMap<String, serde_json::Value> = serde_json::from_str(&text).unwrap();
        assert_eq!(record["v"], 1);
        assert_eq!(record["providers"][0]["id"], "bitwarden");
        assert_eq!(record["providers"][0]["idleLockMinutes"], 15);
        let account = format!("{}{PROVIDERS_RECORD}", crate::RECORD_ACCOUNT_PREFIX);
        assert!(r.creds.load(&account).is_err());
    }

    #[test]
    fn a_record_from_a_newer_build_is_read_but_never_written_over() {
        let r = rig();
        let program = r.program.display().to_string().replace('\\', "\\\\");
        r.creds
            .save_record(
                PROVIDERS_RECORD,
                &format!(
                    r#"{{"v":9,"providers":[{{"id":"bitwarden","program":"{program}"}}],"future":true}}"#
                ),
            )
            .unwrap();
        r.registry.load(&r.creds).unwrap();
        assert_eq!(r.registry.enabled().len(), 1);
        assert!(r.registry.remove("bitwarden", &r.creds).is_err());
        assert!(r
            .registry
            .approve_binding("bitwarden", ITEM, "srv", 3389, None, &r.creds)
            .is_err());
    }

    /// The review's finding: an agent's connects and the webview's searches
    /// kept a vault unlocked for ever. Only an unlock and a connect a person
    /// started count as a use now.
    #[test]
    fn only_a_person_keeps_a_provider_unlocked() {
        let r = rig();
        r.add();
        r.unlock();
        *r.uris.lock() = vec!["rdp://srv".into()];
        let mut now = start();
        for _ in 0..31 {
            now += TICK_INTERVAL;
            r.clock.advance(TICK_INTERVAL);
            // Every 30 s an agent signs in and the webview searches.
            r.registry
                .resolve_for_host(&vault_ref(), &dialed("srv", 3389), Who::Agent, &r.creds)
                .unwrap();
            r.registry.search("bitwarden", "desk", None).unwrap();
            if !r.registry.tick(now).is_empty() {
                break;
            }
        }
        assert!(
            !r.session_is_held(),
            "agent connects or searches kept the vault open past 15 minutes"
        );
    }

    /// The review's finding: through an SSH tunnel or an RD Gateway the
    /// gateway decides where the dialed address lands, so the item's URIs
    /// must not sign in on their own.
    #[test]
    fn through_a_gateway_the_uris_never_match() {
        let r = rig();
        r.add();
        r.unlock();
        *r.uris.lock() = vec!["rdp://srv.example".into()];
        let got = r
            .registry
            .resolve_for_host(
                &vault_ref(),
                &dialed_via("srv.example", 3389, "[GW.Example.]", 22),
                Who::Person,
                &r.creds,
            )
            .unwrap();
        assert!(!format!("{got:?}").contains("hunter2"));
        match got {
            Resolution::NeedsApproval {
                address, port, via, ..
            } => {
                assert_eq!((address.as_str(), port), ("srv.example", 3389));
                assert_eq!(via, Some(Via::new("GW.Example.", 22)));
            }
            Resolution::Login(_) => panic!("signed in through a gateway on the URIs alone"),
        }
        // A direct connect still matches.
        assert!(matches!(
            r.registry
                .resolve_for_host(
                    &vault_ref(),
                    &dialed("srv.example", 3389),
                    Who::Person,
                    &r.creds
                )
                .unwrap(),
            Resolution::Login(_)
        ));
    }

    /// An approval names its gateway: one through a gateway signs in only
    /// through that gateway and port, and a direct one never covers a
    /// gateway.
    #[test]
    fn an_approval_through_a_gateway_names_the_gateway() {
        let r = rig();
        r.add();
        r.unlock();
        let resolve = |d: Dialed| {
            r.registry
                .resolve_for_host(&vault_ref(), &d, Who::Person, &r.creds)
                .unwrap()
        };
        r.registry
            .approve_binding("bitwarden", ITEM, "srv", 3389, None, &r.creds)
            .unwrap();
        assert!(matches!(resolve(dialed("srv", 3389)), Resolution::Login(_)));
        assert!(matches!(
            resolve(dialed_via("srv", 3389, "gw", 22)),
            Resolution::NeedsApproval { .. }
        ));
        r.registry
            .approve_binding(
                "bitwarden",
                ITEM,
                "srv",
                3389,
                Some(&Via::new("GW.", 22)),
                &r.creds,
            )
            .unwrap();
        assert!(matches!(
            resolve(dialed_via("srv", 3389, "gw", 22)),
            Resolution::Login(_)
        ));
        for other in [
            dialed_via("srv", 3389, "gw", 2222),
            dialed_via("srv", 3389, "evil", 22),
            dialed_via("srv", 3390, "gw", 22),
        ] {
            assert!(
                matches!(resolve(other.clone()), Resolution::NeedsApproval { .. }),
                "{other:?}"
            );
        }
        let bindings = r.registry.bindings(&r.creds).unwrap();
        assert_eq!(bindings.len(), 2);
        let through = bindings.iter().find(|b| b.via.is_some()).unwrap().clone();
        assert_eq!(through.via, Some(Via::new("gw", 22)));
        // Revoking the one through the gateway leaves the direct one.
        r.registry.revoke_binding(&through, &r.creds).unwrap();
        assert!(matches!(
            resolve(dialed_via("srv", 3389, "gw", 22)),
            Resolution::NeedsApproval { .. }
        ));
        assert!(matches!(resolve(dialed("srv", 3389)), Resolution::Login(_)));
        // A direct approval is written with no `via`, the way a record from before it reads.
        let text = r.creds.load_record(PROVIDERS_RECORD).unwrap().unwrap();
        assert!(!text.contains("\"via\""), "{}", text.as_str());
    }

    /// The approval dialog prints the address, so one with spaces, a newline
    /// or another control character is refused before anything runs.
    #[test]
    fn an_address_with_spaces_or_control_characters_is_refused() {
        let r = rig();
        r.add();
        r.unlock();
        let before = r.ran();
        for address in [
            "srv\nYes, this is fine",
            " srv",
            "srv ",
            "s rv",
            "srv\t",
            "srv\u{7}",
            "srv\u{85}",
        ] {
            assert!(
                r.registry
                    .resolve_for_host(&vault_ref(), &dialed(address, 3389), Who::Person, &r.creds)
                    .is_err(),
                "{address:?}"
            );
            assert!(
                r.registry
                    .resolve_for_host(
                        &vault_ref(),
                        &dialed_via("srv", 3389, address, 22),
                        Who::Person,
                        &r.creds
                    )
                    .is_err(),
                "via {address:?}"
            );
            assert!(r
                .registry
                .approve_binding("bitwarden", ITEM, address, 3389, None, &r.creds)
                .is_err());
        }
        assert_eq!(r.ran(), before, "nothing reached bw");
    }

    /// Changes to the record from several threads at once all land.
    #[test]
    fn approvals_at_once_are_all_kept() {
        let r = rig();
        r.add();
        std::thread::scope(|s| {
            for n in 0..8u16 {
                let r = &r;
                s.spawn(move || {
                    r.registry
                        .approve_binding("bitwarden", ITEM, "srv", 3000 + n, None, &r.creds)
                        .unwrap();
                });
            }
        });
        assert_eq!(r.registry.bindings(&r.creds).unwrap().len(), 8);
        assert_eq!(r.registry.enabled().len(), 1, "the provider was kept too");
    }

    #[test]
    fn a_failed_unlock_keeps_the_session() {
        let r = rig();
        r.add();
        r.unlock();
        assert!(r.registry.unlock("bitwarden", &UnlockInput::new()).is_err());
        assert!(r.session_is_held());
    }
}
