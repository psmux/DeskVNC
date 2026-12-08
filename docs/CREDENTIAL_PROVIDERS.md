# Credential providers

A credential provider is a password manager a saved credential can keep its
login in instead of DeskVNC. Bitwarden is the first one. The code is in
`crates/vnc-store/src/providers/`.

The default does not change. A password typed into DeskVNC is kept in the OS
keychain, or in the encrypted file when there is no keychain
(`crates/vnc-store/src/creds.rs`). A provider exists for a person only after
they add and configure it. With none added nothing provider related runs: no
`bw` process, no probing of the disk, no status checks.

## Threat model

These must be stopped:

* A compromised webview. It can call any Tauri command and write the SQLite
  `settings` table through `set_app_setting`. It must not be able to add a
  provider, choose the program a provider runs, approve an item for a host,
  or read a password.
* A malicious server. A host the person dials must not receive the login of
  an item meant for another machine. A server can lie about its name, so the
  rule is about the address and port DeskVNC actually dials.
* A gateway in the way. An SSH tunnel's gateway decides where the dialed
  address and port land, and an RD Gateway with no account of its own is
  sent the login itself. The tunnel and gateway settings live in SQLite, and
  a first contact host key is accepted on the webview's word. So a gateway
  is part of the binding, and the item's URIs never approve one.
* Agent plane clients. An agent can open sessions on hosts. It must not be
  able to approve an item for a host or pull a login out.
* A tampered profile database. The `credentials` row naming a vault item is
  stored in clear. A row that names an item for the wrong host, or names
  something that is not an item id, must not sign in anywhere it was not
  meant to.

Out of scope: malware running as the same OS user. It can read process
memory, the keychain entries DeskVNC can read, and the provider's own files.

## How it fits together

* `catalog()` is static data: every provider this build ships, as
  `CatalogEntry { id, name, construct, valid_item_id, detect_program }`.
  It starts nothing.
* `ProviderRegistry` holds only the providers this person added. It starts
  empty. `load()` reads the protected record. Any call for a provider that
  is not added returns `Error::ProviderNotEnabled` before a process starts.
* The protected record is one named record in `CredentialStore`
  (`PROVIDERS_RECORD = "credential-providers"`). It holds the enabled
  providers, each one's `ProviderConfig`, and the approved bindings. It lives
  in the keychain or the encrypted file, never in SQLite. Record accounts
  start with `RECORD_ACCOUNT_PREFIX` (`deskvnc-record:`), and
  `CredentialStore::save`, `load` and `delete` refuse any host id with that
  prefix, so a host id can never reach the record. In the keychain a long
  record is split over entries small enough for Windows Credential Manager.
* While the credential store is locked, or the record is missing, no
  provider is enabled.
* Nothing is written to the record while the store is locked. Add, change
  and remove refuse with the store's locked message before their native
  question. Preferences answers that message with the same master password
  dialog a locked save raises, sends the change once more after the unlock,
  and says plainly that nothing changed when the person closes the dialog.
  A connect that needs a yes to "Use it" while the store is locked fails
  closed without asking, since a yes that cannot be kept must not sign in.

### ProviderConfig

```rust
pub struct ProviderConfig {
    pub id: String,             // a catalog id, e.g. "bitwarden"
    pub program: PathBuf,       // absolute, pinned when the provider is added
    pub idle_lock_minutes: u32, // 1 to MAX_IDLE_LOCK_MINUTES (1440), default 15
}
```

The program is never searched for at run time. `detect_program()` only
suggests a path to the add dialog. It looks at files and runs nothing.

## The trait

```rust
pub trait SecretProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn status(&self) -> ProviderStatus;
    fn unlock_prompt(&self) -> UnlockPrompt;
    fn unlock(&self, input: &UnlockInput) -> Result<()>;
    fn lock(&self);
    fn search(&self, query: &str) -> Result<Vec<VaultItem>>;
    fn login(&self, item_id: &str) -> Result<VaultLogin>;
}

pub enum UnlockPrompt { Delegated, Fields(Vec<UnlockField>) }
pub struct UnlockField { pub id: String, pub label: String, pub kind: UnlockFieldKind }
pub enum UnlockFieldKind { Secret, Text, FilePath }
// UnlockInput: field id to Zeroizing<String>. From<HashMap<String, String>>,
// get(id), insert(id, value), with(id, value). Debug prints ids only.

pub struct VaultLogin {
    pub name: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub targets: Vec<VaultTarget>, // machines the item's login URIs name
}
```

Rules every implementation keeps:

* `construct` and `new` start nothing. Work happens only inside a method.
* `status` never reports `Ready` for a session the provider did not open
  through its own `unlock`.
* A failed `unlock` keeps a session that was already open.
* `login` refuses an item id that is not exactly one of its ids
  (`valid_item_id`) before running anything.
* `VaultLogin` is never serialized. It goes from Rust into the connect.
* Any child process gets an environment built from an allowlist, never the
  app's whole environment.

### Bitwarden specifics

* Runs only `ProviderConfig::program`, with `--nointeraction` on every call.
* Environment: `env_clear()`, then `ENV_ALLOWLIST` (HOME, USERPROFILE,
  APPDATA, LOCALAPPDATA, SYSTEMROOT, COMSPEC, TEMP, TMP, TMPDIR,
  XDG_CONFIG_HOME, LANG, proxies, NODE_EXTRA_CA_CERTS,
  BITWARDENCLI_APPDATA_DIR and a few more), then PATH with the program's own
  directory first. An ambient `BW_SESSION` or `NODE_OPTIONS` never reaches
  `bw`.
* The master password goes to `bw unlock` in an environment variable, the
  session key to later calls as `BW_SESSION`. Neither is ever an argument.
* Only `bw`'s own "Vault is locked." line drops the held session key.
* On Windows `bw.cmd` runs through `cmd.exe`. Rust 1.77.2 and later quote
  batch arguments or refuse them with `InvalidInput`; the test
  `batch_metacharacters_reach_bw_as_data` checks this on every CI platform.

## Adding a provider

1. Write `crates/vnc-store/src/providers/<name>.rs` with a type implementing
   `SecretProvider`, a `construct(&ProviderConfig) -> Arc<dyn SecretProvider>`,
   a `valid_item_id(&str) -> bool` that accepts exactly the provider's id
   format, and a `detect_program() -> Option<PathBuf>`.
2. Put a runner trait between the provider and its process (like `BwRunner`)
   so tests use recorded answers, never a real vault.
3. Add one `CatalogEntry` to `CATALOG` in `registry.rs`. The id is stored in
   credentials forever: lower case, never changed once shipped.
4. Fill `VaultLogin::targets` from the item's URIs, or every connect will
   need an approval.
5. Tests: nothing runs at construction, a wrong unlock keeps the session,
   the environment is scrubbed, bad item ids never reach the process.

The shell needs no change for a new provider: it lists the catalog and
renders the `UnlockPrompt` it is given.

## The binding rule

A connect may go through a gateway, `Dialed::via`, a `Via { address, port }`:

* an SSH tunnel's gateway (its host, or the VNC address when it names none,
  and its port), for every protocol;
* any RD Gateway, its host and port (443 when none). A gateway with no
  account of its own is offered the login itself, and one with its own
  account or an access token still decides where the inner session lands,
  so both count.

A connect through both is refused with `password-manager-link`.

A vault item signs in to a host only when one of these holds:

1. The connect goes through no gateway, and one of the item's login URIs
   names the dialed host. Addresses compare by `address_key`: brackets gone,
   an IP address in its canonical form (`FE80:0::1` is `fe80::1`), anything
   else through `normalize_address` (case and a trailing dot ignored). No
   short name folding: `srv01` is not `srv01.corp.example`. A URI that names
   a port must name the dialed port. A URI with no port names every port.
   The scheme is not compared.
2. The person approved exactly this (provider, item id, address, port, via)
   before. Approvals live in the protected record. An approval through one
   gateway covers neither a direct connect nor another gateway, and a direct
   approval covers no gateway. A record written before `via` existed reads
   as direct approvals.

Otherwise the answer is `Resolution::NeedsApproval`, which carries no
password, and names the gateway for the dialog. The address and port are
the ones actually dialed, after the default port is filled in, never a name
the server reported. An address (or gateway address) with whitespace or a
control character anywhere in it is refused before the provider runs.

### A server that redirects the session

An RDP server can send the client to another machine (a Server Redirection
PDU: a session host farm, or the GNOME handover to the same host). The
session rewrites the host it dials next, and before that attempt the
reconnect gate (`remote_core::CredentialGate`) is given the host and port it
will actually dial, not the address the session started with. A login that
came from a vault item follows the redirection only when one of these holds:

1. The target is the same host and port the session dialed
   (`Dialed::is_same_machine`, the `address_key` rule above). The item is
   then resolved again for that host, as on every reconnect.
2. The item's URIs name the target, by rule 1 above with the same `via`, so
   through a gateway they never do.
3. The person approved this (provider, item id, target address, target
   port, via) before.

Otherwise the session stops with `provider-binding-refused:<id> the server
redirected this session to <target>, which the login is not allowed for;
connect to it directly to approve it`, before the next attempt dials, so
nothing is sent. No dialog is shown in the middle of a session: the person
connects to the target directly and approves it there. Agent and person
sessions behave the same. A session whose login did not come from a vault
has no gate and follows every redirection as before.

Only an unlock and a connect a person started (`Who::Person`) restart the
idle time. An agent's connect, an automatic reconnect and a search from the
webview do not.

## API the shell (src-tauri) must call

All calls block. Wrap them in `spawn_blocking`.

```rust
// state
ProviderRegistry::new() -> ProviderRegistry           // empty, runs nothing
registry.load(&CredentialStore) -> Result<()>         // at startup, and after
                                                      // the credential store unlocks
// Preferences
registry.catalog() -> Vec<CatalogInfo>                // { id, name, enabled }, runs nothing
registry.detect_program(id) -> Result<Option<PathBuf>> // suggestion for the add dialog
registry.enabled() -> Vec<EnabledProvider>            // { id, name, program, idleLockMinutes }
registry.add(ProviderConfig, &CredentialStore) -> Result<()>
registry.remove(id, &CredentialStore) -> Result<()>
registry.bindings(&CredentialStore) -> Result<Vec<ApprovedBinding>>
registry.revoke_binding(&ApprovedBinding, &CredentialStore) -> Result<()>

// per added provider
registry.status(id) -> Result<ProviderStatus>         // runs the program: added ones only
registry.unlock_prompt(id) -> Result<UnlockPrompt>
registry.unlock(id, &UnlockInput) -> Result<()>       // UnlockInput::from(HashMap<String, String>)
registry.lock(id) -> Result<()>
registry.lock_all()
registry.search(id, query: &str, near: Option<VaultNear>) -> Result<Vec<VaultItem>>

// connect
linked_vault_item(&Store, &HostProfile) -> Result<Option<VaultRef>>   // unchanged
registry.resolve_for_host(&VaultRef, &Dialed { address, port, protocol, via }, Who,
                          &CredentialStore)
    -> Result<Resolution>  // Login(VaultLogin) | NeedsApproval { provider, item_id,
                           //   item_name, username, address, port, via }
registry.approve_binding(provider, item_id, address, port, via: Option<&Via>,
                         &CredentialStore) -> Result<()>

// timer
registry.tick(SystemTime::now()) -> Vec<String>       // every TICK_INTERVAL (30 s);
                                                      // returns ids it locked to announce
```

What the shell must do:

* Keep one `ProviderRegistry` in managed state, built with `new()`, and call
  `load` at startup and again whenever the credential store is unlocked
  (the file fallback starts locked).
* Run `tick` on a timer every `TICK_INTERVAL`. Emit the change event for the
  ids it returns. Also call `lock_all` when the OS reports sleep or screen
  lock, if the shell can see that.
* Never list provider status for the catalog. Only call `status` for ids in
  `enabled()`.
* `add` must take a program the person picked or confirmed in a native file
  dialog opened by Rust, not a path string the webview supplies on its own.
  The add and remove commands should be confirmed outside the webview too.
* `approve_binding` must only follow Use it in a native dialog shown by Rust
  (for example `tauri-plugin-dialog`), which shows the item name, user name,
  address and port from `NeedsApproval`, and the gateway when `via` is set.
  Text from the vault is printed on one line (control characters become
  spaces).
* Pass `Who::Person` only for a connect a person started.
* Give every session that signs in from a vault a reconnect gate
  (`remote_core::CredentialGate` in `ConnectOptions::credential_gate`). Every
  automatic reconnect asks it first; it resolves the item again as an agent
  would, so a lock, a removal or a revoked approval since the session
  started stops the session instead of signing in with the password it
  fetched before. Never expose `approve_binding` as a
  command the webview or the agent plane can call directly.
* On `Resolution::Login`, use `login.into_stored(kind)` as today. On
  `NeedsApproval`, ask; on no, fail the connect. On any `Err`, fail the
  connect with the `password-manager-link` error. Never fall back to a
  keychain password or a prompt for a credential kept in a vault. This
  covers `ProviderNotEnabled` after a provider was removed.
* Agent sessions take the same path, but an agent never gets the approval
  dialog. `NeedsApproval` fails the agent's connect with a message telling
  the person to connect once by hand. That message never carries the item's
  name.
