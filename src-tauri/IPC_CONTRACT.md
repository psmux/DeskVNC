# IPC contract (shell ⇄ webview)

Every Tauri command, its exact JS call signature, and every event payload.
This file plus [`FRAME_FORMAT.md`](./FRAME_FORMAT.md) (the byte-exact binary
framing) are the contract of record. **If you change a Rust signature or a
serde attribute, change this file and `ui/src/lib/types.ts` in the same
commit.**

## Rules that bite

1. **Argument names.** Tauri converts camelCase JS keys to snake_case Rust
   parameters. A Rust `host_id: String` is invoked as `{ hostId }`. Sending
   the wrong key is not a type error on either side, it fails at runtime with
   "invalid args".
2. **Casing of returned data.** Everything in `vnc_store::models` is
   `#[serde(rename_all = "camelCase")]`. `vnc_core::SessionStats` is **not**, its fields stay snake_case. `vnc_core::SessionState` and `QualityPreset`
   are `rename_all = "kebab-case"`.
3. **Whole structs, not patches.** `save_host` / `save_group` / `save_tag`
   deserialize a *complete* struct. A partial object is rejected; build from
   `blankHostProfile()` in `ui/src/lib/types.ts`.
4. **Binary bodies.** `send_input` and `capture_thumbnail` take a raw
   `ArrayBuffer` as the invoke *body* with metadata in **headers**, not a JSON
   argument object.
5. **Errors.** Every command returns `Result<_, String>`; a rejection surfaces
   as a thrown string in JS. `safeInvoke` swallows these, `mustInvoke` does not.
6. **Where the types live.** The protocol agnostic half of the contract
   (`SessionState`, `SessionEvent`, `SessionStats`, `ClientCommand`,
   `CredentialRequest`, `QualityPreset`, `PinScheme`, `Rect`) moved from
   `vnc-core` into the `remote-core` crate, and pixel conversion moved into
   `remote-pixel`, so a second protocol can share them. Both are re-exported
   at their old `vnc_core::` paths, so every name in this document still
   resolves where it did. **Nothing on the wire changed**: the same JSON keys,
   the same kebab-case tags, the same snake_case `SessionStats`. The shell now
   spawns a session through `ProtocolRegistry` in `src-tauri/src/state.rs`
   rather than calling `Session::spawn` directly; a lookup for a protocol this
   build does not implement returns `None` and `connect_session` rejects with
   a message.

---

## Hosts / library, `commands/hosts.rs`

| Command | JS call | Returns |
|---|---|---|
| `list_hosts` | `invoke("list_hosts")` | `HostProfile[]` |
| `get_host` | `invoke("get_host", { hostId })` | `HostProfile \| null` |
| `save_host` | `invoke("save_host", { profile })` | `HostProfile` (echoes the input) |
| `delete_host` | `invoke("delete_host", { hostId })` | `void` |
| `touch_connected` | `invoke("touch_connected", { hostId })` | `void` |
| `list_groups` | `invoke("list_groups")` | `HostGroup[]` |
| `save_group` | `invoke("save_group", { group })` | `HostGroup` |
| `delete_group` | `invoke("delete_group", { groupId })` | `void` |
| `list_tags` | `invoke("list_tags")` | `HostTag[]` |
| `save_tag` | `invoke("save_tag", { tag })` | `HostTag` |
| `delete_tag` | `invoke("delete_tag", { tagId })` | `void` |
| `set_host_tags` | `invoke("set_host_tags", { hostId, tagIds })` | `void` |
| `set_hosts_group` | `invoke("set_hosts_group", { hostIds, groupId? })` | `void` |
| `add_tag_to_hosts` | `invoke("add_tag_to_hosts", { hostIds, tagId })` | `void` |
| `remove_tag_from_hosts` | `invoke("remove_tag_from_hosts", { hostIds, tagId })` | `void` |
| `list_history` | `invoke("list_history", { hostId? limit? })` | `HistoryEntry[]` (newest first, `limit` defaults to 100) |
| `get_thumbnail` | `invoke("get_thumbnail", { hostId })` | `ArrayBuffer`, raw PNG bytes, **empty** when there is no thumbnail |

`set_hosts_group`, `add_tag_to_hosts` and `remove_tag_from_hosts` are the
bulk counterparts to `save_host` and `set_host_tags`, for a multi-selection
drag in the Library. Each runs as one database transaction: either every host
in `hostIds` is updated, or (on error, e.g. an unknown `groupId`) none is. An
empty `hostIds` is a no-op, not an error. `groupId` omitted or `null` on
`set_hosts_group` removes every host in the selection from its group.
`add_tag_to_hosts`/`remove_tag_from_hosts` touch only the one tag named by
`tagId`, every other tag already on each host is left alone, unlike
`set_host_tags`, which replaces a single host's whole tag set.

`get_thumbnail` returns `tauri::ipc::Response`, so the webview receives an
`ArrayBuffer`, not base64. Build a blob URL and **revoke it** when it is
replaced or the component unmounts:

```ts
const buf = await invoke<ArrayBuffer>("get_thumbnail", { hostId });
const url = buf.byteLength ? URL.createObjectURL(new Blob([buf], { type: "image/png" })) : null;
// … later: if (url) URL.revokeObjectURL(url);
```

### `HostProfile` (`vnc_store::HostProfile`, camelCase)

`id`, `friendlyName`, `address`, `port`, `groupId`, `osHint`, `serverHint`,
`securityPref`, `qualityPref`, `colorDepth`, `scalingMode`, `keyboardMode`,
`passthrough`, `viewOnly`, `sshTunnel`, `wolMac`, `wolBroadcast`, `networkId`,
`certPin`, `hasPassword`, `thumbnailAt`, `lastConnected`, `connectCount`,
`tags` (tag ids joined from `host_tags`), `createdAt`, `updatedAt`,
`protocol`, `rdpSettings`, `sshSettings`, `macSession`, `credentialId`.

`macSession` is for macOS Screen Sharing: what to do when someone else is
logged in at the Mac. `"share"` asks to share that person's screen (they get a
prompt on the Mac and have to accept), `"separate"` logs in to a session of
one's own, and `null` (or any value this build does not know) asks each time.
Other servers ignore it. A webview that predates the field omits it and the
column keeps its value only if that webview sends the profile it read.

`credentialId` names the saved credential the host signs in with (see
[Saved credentials](#saved-credentials-commandscredentialsrs)), or is `null`
for a host that keeps its own. It carries `#[serde(default)]` like the blobs,
and an empty string is stored as `null`. An id that names nothing, or a
credential that does not fit the host's protocol, resolves to the host's own
entry, so such a host still lists, edits and connects (it asks).

`protocol` is `"vnc"` (the default), `"rdp"` or `"ssh"`. It is text rather than an
enum so a protocol a future build adds is a row and not a schema change, and
so a value this build does not recognise stays listable, editable and
deletable rather than becoming a tile that vanished. `connect_session`
refuses to dial such a profile, with a message, rather than falling back to
VNC.

`rdpSettings` is a nullable JSON blob of RDP-only options, `null` for a VNC
host. `null` and `"{}"` are different and must stay different: "not an RDP
profile" is not "an RDP profile with nothing set". The store never parses it,
so a malformed blob cannot break the library; `connect_session` is where it
is read, and there a parse failure **fails the connect** rather than
substituting defaults, because defaulting would turn a deliberate "network
level authentication required" into whatever this build happens to default
to. See [the `rdpSettings` blob](#the-rdpsettings-blob).

Both fields carry `#[serde(default)]` on the Rust side, which is not
decoration: `save_host` deserializes a **whole** `HostProfile`, so without
them a webview build predating these fields would fail every save with
"invalid args".

The UI additionally carries **`favorite`** and **`online`**. Neither is a
column in the `hosts` table nor a field on the Rust struct, they are
client-side only and are stripped before `save_host`. Adding either to the
backend means a schema migration plus a `models.rs` field.

`qualityPref` uses the stored shorthand `"auto" | "high" | "medium" | "low" |
"bw"`. This is **not** the same spelling as the `QualityPreset` enum on the
wire, see `set_quality` below.

Other models: `HostGroup` = `{ id, name, parentId, sort }`; `HostTag` =
`{ id, name, color }`; `HistoryEntry` =
`{ id, hostId, connectedAt, durationS? securityType? disconnectReason?,
protocol }` (the three `?` fields are nullable). `protocol` is `"vnc"` or
`"rdp"`; rows written before the column existed read `"vnc"`, which is what
they were. For an RDP row the `securityType` vocabulary is `nla-ntlm`, `tls`
and, from phase 3, `nla-kerberos`, the same tokens the `authenticating`
state carries.

### The `sshSettings` blob

camelCase JSON, mirroring `vnc_store::SshSettings`, which flattens
`remote_core::SshOptions` into itself so the blob is one flat field list. Same
rules as [`rdpSettings`](#the-rdpsettings-blob): `null` and `"{}"` are
different and must stay different, the store never parses it, and a parse
failure **fails the connect** rather than substituting defaults. That last
rule matters more here than for RDP: silently defaulting would turn a
deliberate "attach to this named tmux session" into "start a fresh shell",
which loses the user's work in exactly the situation the setting exists to
protect.

```jsonc
{ "v": 1,
  // Which multiplexer to attach to on the far side. This is the setting that
  // decides whether a reconnect returns the user to their work or to an empty
  // prompt: an SSH connection owns the remote PTY, so when the link dies the
  // PTY is destroyed and everything under it gets SIGHUP. Only a multiplexer,
  // whose session belongs to the remote machine, survives that.
  //
  // "auto" (the default) asks the far side what it has and takes the best
  // answer, falling back to a plain login shell when it has nothing. That is
  // the only setting that is right across a mixed fleet.
  "multiplexer": "auto",   // auto | none | psmux | tmux | screen | zellij | custom
  "sessionName": "deskvnc",
  "customCommand": null,   // for "custom"; `{session}` is substituted
  "fallbackToShell": true, // ignored by "auto", which treats "nothing installed"
                           // as an answer rather than a failure
  "startupCommand": null,  // runs instead of the login shell, inside the multiplexer
  "startupCommand": null, // runs instead of the login shell, inside the multiplexer
  // Enter WSL on a Windows host instead of its native shell. This changes
  // WHERE the multiplexer is looked for: a WSL user's tmux lives inside the
  // distribution, so the probe runs in there too. Probing Windows would
  // answer for the wrong machine.
  "wsl": false,
  "wslDistro": null,      // null or empty means the Windows default distro
  "term": "xterm-256color",
  "cols": 80, "rows": 24,
  // Store-only, the UI's business rather than the protocol's.
  "fontSize": 13, "scrollback": 10000 }
```

**`sessionName` is validated, not cosmetic.** It is pasted into a command line
the remote shell parses, so anything outside `[A-Za-z0-9_-]` (max 64, non
empty) is rejected by the shell before a session is spawned. Quoting it
correctly for an unidentified shell is not attempted: the POSIX and Windows
dialects quote differently, and that mismatch is exactly where an injection
would hide. The UI must apply the same rule so the user sees the error in the
form rather than as a failed connect.

### The `rdpSettings` blob

camelCase JSON, mirroring `vnc_store::RdpSettings`, which flattens
`remote_core::RdpOptions` into itself so the blob is one flat field list
rather than two nested ones.

```jsonc
{ "v": 1,                                  // blob version, absent means 1
  "clipboard": true, "microphone": false,
  "consoleSession": false, "restrictedAdmin": false,
  // …RdpOptions, flattened:
  "serverName": null, "domain": "CORP",
  "nla": "required",                       // "required" | "allow-fallback"
  "legacyTls": false,
  "colorDepth": "auto",                    // "auto"|"bpp15"|"bpp16"|"bpp24"|"bpp32"
  "codecs": { "uncompressed": true, "interleavedRle": true, "planar": true,
              "nscodec": true, "remotefx": true, "clearcodec": true,
              "progressive": true, "avc420": true, "avc444": true },
  "audio": "play-locally",                 // "play-locally"|"leave-at-server"|"off"
  "monitors": "primary",                   // "primary" | "all" | { "selected": [0,1] }
  "dynamicResolution": true,
  "keyboardLayout": 0, "clientName": "",
  "performance": { "disableWallpaper": false, "disableFullWindowDrag": false,
                   "disableMenuAnimations": false, "disableTheming": false,
                   "disableCursorShadow": false, "disableCursorBlinking": false,
                   "enableFontSmoothing": false, "enableDesktopComposition": false },
  "gateway": null, "autologon": true, "kdcProxyUrl": null,
  "sendMstshashCookie": false, "allowAutoReconnect": true,
  "desktopScaleFactor": 100 }
```

**No secret ever appears in this blob.** The domain does, because a domain is
not a secret and belongs with the connection configuration; the user name and
password live in the keychain. That is the same rule `sshTunnel` states.

Unknown fields are ignored, so a blob written by a newer build still parses.
What a newer build cannot do is change what an existing field *means* without
bumping `v`, and a blob whose `v` exceeds what this build understands is an
error rather than a downgrade. Field level defaults handle a field being
added or removed; `v` handles a field whose meaning changed, which is on the
roadmap for the codec set and the gateway block.

An editor that round trips this blob **must re-emit fields it does not
recognise**. Parsing into a typed object and writing a fresh one drops a
newer build's fields silently, and the one that matters is `legacyTls`: the
host quietly stops being reachable. Losing a relaxation fails in the safe
direction, but it still fails.

---

## Credentials, `commands/credentials.rs`

| Command | JS call | Returns |
|---|---|---|
| `save_password` | `invoke("save_password", { hostId, creds })` | `void` |
| `has_password` | `invoke("has_password", { hostId, protocol? })` | `boolean` |
| `saved_user_names` | `invoke("saved_user_names", { hostId })` | `{ vncUser, rdpUser, rdpDomain, sshUser }`, each `string \| null` |
| `delete_password` | `invoke("delete_password", { hostId, keepUserNames? })` | `void` |
| `credential_backend` | `invoke("credential_backend")` | `"OsKeychain" \| "EncryptedFile" \| "Locked"` |
| `unlock_credentials` | `invoke("unlock_credentials", { masterPassword })` | `string[]`: host ids whose saves waited for the unlock and are now written. Creates the encrypted file the first time. |
| `credential_status` | `invoke("credential_status")` | `{ backend, vaultExists, parkedSaves }` |

`creds` is a `StoredCredentials`:
`{ vncPassword? vencryptUser? vencryptPass? sshPassphrase? rdpUser? rdpDomain?
rdpPassword? }`.

`save_password` also sets the host's `hasPassword` when the stored blob then
holds a password of any kind (an SSH key passphrase alone does not count), and
`delete_password` clears it. `saved_user_names` returns account names only, so
the editor can show them; no password ever comes back.

`delete_password` without `keepUserNames` (or with `false`) drops the host's
whole entry, as it always has. With `keepUserNames: true` it removes only the
secrets: `vncPassword`, `vencryptPass`, `sshPassphrase`, `rdpPassword`,
`rdgPassword` and `sshPassword`. `vencryptUser`, `rdpUser`, `rdpDomain` and
`sshUser` stay. When no user name or domain is left the entry is dropped. A
store that cannot be read (locked) is an error, not a whole delete. The
host editor's and the library's "Forget saved password" send `true`.

`has_password`'s `protocol` narrows the question to "a credential this
protocol could use": `"rdp"` asks for `rdpPassword`, `"vnc"` for
`vncPassword` or `vencryptPass`. Omit it and the answer is "any credential at
all", which is what the key icon has always meant and stays the behaviour for
a caller that predates the argument. With two protocols the coarse answer
starts lying: a host holding only an SSH passphrase would claim to have what
it needs.

The three `rdp*` fields carry no snake_case `alias`, unlike the four above
them. Those aliases exist for one specific reason, blobs written before the
camelCase switch, and no such blob can contain a field that did not exist
then.

`save_password` **merges per field**: only the fields present (non-null) in
`creds` are overwritten, so saving a VNC password never disturbs a stored SSH
passphrase and vice versa. Clearing everything is `delete_password`.

**SECURITY INVARIANT: passwords only travel JS → Rust.** There is deliberately
no `get_password` command. Stored credentials are loaded inside
`connect_session` on a blocking thread and never cross back into the webview.

`StoredCredentials` is also the at-rest keychain/vault JSON. It keeps
snake_case `serde(alias = …)`es on every field so blobs written before the
camelCase switch still deserialize.

`save_password` and `delete_password` refuse a `hostId` that starts with
`credential:`, the account prefix saved credentials use, so a host write can
never erase a saved credential's secret.

### Saved credentials, `commands/credentials.rs`

| Command | JS call | Returns |
|---|---|---|
| `list_saved_credentials` | `invoke("list_saved_credentials")` | `SavedCredential[]`, by name |
| `save_saved_credential` | `invoke("save_saved_credential", { credential, secret? })` | `SavedCredential` as stored |
| `delete_saved_credential` | `invoke("delete_saved_credential", { credentialId, keepOnHosts })` | `string[]`: ids of the hosts that were unlinked |

`SavedCredential` is `vnc_store::CredentialProfile`:
`{ id, name, kind, username?, domain?, keyPath?, hasSecret, vault, createdAt, updatedAt }`.
`kind` is `"password"` (fits VNC, RDP and SSH) or `"ssh-key"` (SSH only);
`domain` is read by RDP only and `keyPath` by `ssh-key` only. Nothing in it is
secret: the password or key passphrase is `secret`, sent JS to Rust only, and
kept in the same credential store a host's password is in, under the account
`credential:<id>`. `hasSecret` only says it is there. An absent or empty
`secret` keeps the stored one, except when `kind` changed, where the old
secret is forgotten (a password is not a passphrase). A locked encrypted
file parks the secret as `save_password` does and the call fails with the
locked message after the row is saved.

`vault` says where the user name and password live: `null` for DeskVNC's own
store, as above, or `{ provider, itemId, itemName }` (`vnc_store::VaultRef`,
`itemName` is `string | null`) for an item in a password manager, read at each
connect; see [below](#saved-credentials-kept-in-a-password-manager). It names
the item and holds no secret. It is `#[serde(default)]`, so a webview that
predates it, or sends `null`, saves a credential kept in DeskVNC. Saving one
with `vault` set:

- `kind` must be `"password"`; an SSH key credential is kept in DeskVNC only.
- `provider` and `itemId` must be non-blank; they are stored trimmed, and a
  blank `itemName` is stored as `null`. `itemName` is the item's name when it
  was picked, for display, and is refreshed only when the item is picked
  again.
- `secret` must be absent or empty.
- `username`, `domain` and `keyPath` are stored as `null` and `hasSecret` as
  false, whatever was sent.
- A credential that was kept in DeskVNC loses its secret (`credential:<id>`)
  before the row changes. With the encrypted file locked that is refused, and
  nothing changes.

Moving a credential back to DeskVNC (`vault: null`) writes the three columns
as `null`, and `hasSecret` is whether a `secret` came with it; an empty
credential asks until one is saved. A row with only one of provider and item
id (a hand edit) reads as `vault: null` with no secret, so its hosts ask.

The refusals reach the webview as these exact strings:

| When | Error |
|---|---|
| `vault` set and a `secret` sent | `invalid data: a credential kept in a password manager has no password in DeskVNC` |
| `vault` set and `kind` is not `"password"` | `invalid data: a credential kept in a password manager signs in with a password, not an SSH key` |
| `vault` set and `provider` or `itemId` blank | `invalid data: a credential kept in a password manager needs an item` |
| moving to a vault while the encrypted file is locked and a secret is kept | `invalid data: unlock DeskVNC's saved passwords first, so the password kept for this credential can be removed` |
| `keepOnHosts` on a credential kept in a password manager | `invalid data: a credential kept in a password manager is not copied onto its hosts; delete it and they will ask` |

The locked one deliberately matches neither `/credential store is locked/i`
nor `/is locked; unlock it/i`, the patterns the webview reads as a locked
store.

Every connect path resolves a host through `vnc_store::resolve_host_credentials`:
the host's own entry, with the saved credential written over the fields its
protocol reads (VNC `vncPassword` and the `vencrypt*` pair, RDP `rdp*`, SSH
`sshUser`, `sshPassword` and `sshPassphrase`). Fields the protocol does not
read stay the host's, so an RD Gateway password and a VNC host's SSH tunnel
passphrase are untouched. An `ssh-key` credential also sets the SSH auth kind
to key file and its `keyPath`, in the terminal and in the Files sidecar.

When a linked host's sign in fails and the person types something else at
the prompt with "remember" ticked, the typed credential is saved on that host
and the host is unlinked; the saved credential and its other hosts are left
alone. The exception is a credential kept in a password manager: the typed
login is saved as that host's own, but the host keeps naming the credential,
so the next connect still uses the item until another credential is picked
in the editor. A `credentialId` that names nothing is cleared as before.

`delete_saved_credential` unlinks every host that used the credential in one
transaction and removes its secret. With `keepOnHosts`, each of those hosts
first gets its own copy (and, for a key, the key file in its SSH settings),
so it keeps connecting; a copy that cannot be written (the store is locked)
fails the call before anything is deleted. Without it, those hosts ask on
their next connect. A credential kept in a password manager has nothing to
copy, so `keepOnHosts: true` on one is refused before anything changes.
Deleting it never changes anything in the password manager.

The agent plane's `hosts.list` counts a saved credential with a secret in
`credentialStored`, and one kept in a password manager only while that
provider is added and unlocked (an agent cannot unlock one, so a locked or
removed provider means the connect would fail). It sends nothing else about
it: not which item, nor its name.

### Saved credentials kept in a password manager

A host signs in from a password manager by naming, with `credentialId`, a
saved credential whose `vault` is set. Whether it does is decided in one
place, `vnc_store::linked_vault_item`, and every connect path asks it. It
returns the item when the credential the host names fits the host's protocol
(so never on a Boundary computer) and is a password credential with a
`vault`; for anything else, including a dangling id, it returns none and the
host resolves as described above. A store error while deciding fails the
connect with `password-manager-link: `; it is never read as "no vault item",
which would sign in with a password DeskVNC keeps, or prompt.

A credential kept in a password manager is a password credential, so an SSH
host that picks one signs in with a password, exactly as with a password
credential kept in DeskVNC. An SSH host on a key or an agent names no
password credential and never reaches a vault.

What a connect signs in with, in order:

1. The host's own entry.
2. The saved credential written over it. For a credential kept in a password
   manager that blanks the fields its protocol reads, since DeskVNC holds no
   user name or password for it.
3. The item's user name and password, fetched in Rust (`linked_credentials`)
   and laid over that result with the protocol's own sign in fields removed.
   What an item has no slot for, an RD Gateway password or an SSH key's
   passphrase, is still read from DeskVNC's store. The user name goes to the
   driver whole: for RDP a `DOMAIN\user` name is not split here, so its own
   domain wins over the profile's configured one, and a bare name gets the
   configured one.

A connect that asks to be prompted (`ignoreStoredCredentials: true`) does not
read the item, and still leaves those sign in fields out, so the prompt opens
without a user name rather than with an account saved before.

The item signs in only to the machine this connect actually dials: the
`address` and `port` `connect_session` was given (after the default port is
filled in) or `files_connect`'s `config.host` and `config.port`, never the
profile's address or a name the server reports. It may when one of the
item's login URIs names that host (and that port, when the URI names one)
and the connect goes through no gateway, or when the person approved
exactly this provider, item, address, port and gateway before.

A gateway is a machine that decides where that address and port land: the
SSH tunnel's gateway of a host with `ssh_tunnel` enabled (its host, or the
host's address when it names none, and its port), or any RD Gateway,
whether it is sent the login or signs in with an account or access token of
its own, since either way it picks where the inner session lands. Through
one, the URIs never match: the person is asked, and the approval is kept
for that gateway only. A connect through both a tunnel and an RD Gateway
fails with `password-manager-link`. An address with whitespace or a
control character in it fails with `password-manager-link` before the
provider runs. See `docs/CREDENTIAL_PROVIDERS.md`, "The binding rule".

A session that signed in from a vault item asks the vault again before
every automatic reconnect, as an agent would (no dialog, no unlock window).
If the provider was locked or removed, or the approval revoked, the session
stops with that error as its `Disconnected` reason instead of signing in
with the password it fetched before. The Reconnect button connects anew and
goes through the full rule.

An RDP Server Redirection is checked the same way, against the machine the
server named. The login follows it to the same host and port, to a host the
item's URIs name (never through a gateway), or to a target approved for this
item through the same gateway. Anywhere else the session stops before
dialing with `Disconnected` reason `provider-binding-refused:<id> the server
redirected this session to <host>:<port>, which the login is not allowed
for; connect to it directly to approve it`. No dialog is shown mid session,
for a person or an agent. Sessions whose login is not from a vault follow
every redirection as before.

Every failure fails the connect. Nothing falls back to a password DeskVNC
keeps or to a prompt. The error is a plain string. For the three provider
symbols it is the symbol, a colon, the provider id, a space and a sentence:
`provider-locked:bitwarden Bitwarden is locked; unlock it to use the
passwords it holds`. The webview takes the id from between the colon and the
first space and passes it to `request_secret_provider_unlock` for "Unlock and
retry". The id comes from a stored row, so only `a-z`, `0-9` and `-` are kept
and an empty one reads `unknown`. `password-manager-link` carries no id:
`password-manager-link: <sentence>`.

| Symbol | When | A person's connect | An agent's connect |
|---|---|---|---|
| `provider-locked` | the provider is locked | Rust opens the unlock window (as `request_secret_provider_unlock` does) over the window that connected, then fails. Retrying after the unlock works. | fails, opens nothing |
| `provider-binding-refused` | the item's URIs do not name the dialed host, or the connect goes through a gateway, and nothing approved it | Rust asks in a native dialog: `Use the Bitwarden login "<item>" (<username>) for <address>:<port>?`, or with a gateway `... for <address>:<port> through the gateway <gateway>:<port>?`, with the buttons "Use it" and "Don't use". Use it stores the approval and the connect goes on; Don't use fails. | fails, never asks, and the message does not name the item; the person connects once and chooses Use it |
| `provider-removed` | the credential names a provider that is not added (any more) | fails | fails |
| `password-manager-link` | anything else: the store, the provider's program, an item that is gone | fails | fails |

`diagnose.ts` keys on these symbols, so a locked vault is not read as a
rejected password. A connect is an agent's when the agent plane opened its
session, or asked to open that machine in the last 60 seconds
(`Providers::note_agent_dial`); a Files sidecar an agent opens is always the
agent's. The mark is set only when the agent's open will dial (not for a
machine already open) and the first connect that finds it uses it up. Only
a person's connect restarts a provider's idle time.

The Files panel of an SSH host (`files_connect` and an agent's sidecar) takes
the same user name and password. No other protocol has one.

Not covered: the toolbar terminal (`ssh_connect`), an SSH tunnel's own login
(`tunnel::establish`), the WSL distro list and the phone app read DeskVNC's
own store only, so they ask. Bitwarden's master password reprompt on an item
is not honoured.

## Password managers, `commands/providers.rs`

Opt in. Nothing here runs until a person adds a provider: the registry starts
empty, which providers were added is read from a record in the credential
store (never SQLite, which the webview can write through `set_app_setting`),
and with none added every command answers from memory, starts no process and
no timer runs. While the encrypted file fallback is locked no provider is
enabled; `unlock_credentials` loads them again.

| Command | JS call | Windows | Returns |
|---|---|---|---|
| `secret_provider_catalog` | `invoke("secret_provider_catalog")` | main | `{ id, name }[]`, every provider this build ships. Static, starts nothing. |
| `secret_providers` | `invoke("secret_providers")` | main | `ProviderInfo[]` for ADDED providers only: `{ id, name, state, account, detail, idleLockMinutes, program }`. `program` is the absolute path the provider was added with (not a secret), so Preferences can offer Change prefilled. `state` is `"ready" \| "locked" \| "signedOut" \| "notInstalled" \| "error"`; `account` and `detail` are `string \| null`. With none added, `[]` and no process starts. |
| `detect_secret_provider_program` | `invoke("detect_secret_provider_program", { provider })` | main | `string \| null`, a suggested program path for the add dialog. Looks at files only. |
| `add_secret_provider` | `invoke("add_secret_provider", { provider, program, idleLockMinutes })` | main | `void`. `program` must be an absolute path to an existing file, with no line break or other control character. `idleLockMinutes` is clamped to 1 to 1440. Rust then shows a NATIVE confirmation naming the provider, the program and the idle time; Cancel rejects with `provider-add-cancelled: …`. For a provider already added the dialog is titled "Change", its button says "Change", and it shows the old and new program and idle time where they differ; a yes replaces them and locks it. Preferences reaches this through each added provider's Change button. |
| `remove_secret_provider` | `invoke("remove_secret_provider", { provider })` | main | `void`, after a NATIVE confirmation that says how many saved credentials use it; Cancel rejects with `provider-remove-cancelled: …`. Its approvals are deleted. Credentials that name its items are kept and fail with `provider-removed` until edited. |
| `request_secret_provider_unlock` | `invoke("request_secret_provider_unlock", { provider })` | main, `session-*` | `void`. Opens (or focuses) the window `provider-unlock-<provider>` at `index.html?providerUnlock=<provider>`, 420 by 320, centred, owned by the calling window, with no menu bar (built hidden, the app menu taken off on Windows and Linux, then shown). Rejects with `provider-removed: …` for a provider that is not added. |
| `secret_provider_unlock_prompt` | `invoke("secret_provider_unlock_prompt", { provider })` | `provider-unlock-<provider>` only | `{ name, kind: "delegated" } \| { name, kind: "fields", fields: { id, label, kind: "secret" \| "text" \| "filePath" }[] }`. `name` is the provider's display name, e.g. `"Bitwarden"`. |
| `unlock_secret_provider` | `invoke("unlock_secret_provider", { provider, fields })` | `provider-unlock-<provider>` only | `void`. `fields` is `{ [id]: string }`, keyed by the prompt's field ids. Rejects with the provider's sentence on a wrong master password. On success `secret-providers-changed` is emitted and the page closes its own window. |
| `lock_secret_provider` | `invoke("lock_secret_provider", { provider })` | main | `void` |
| `search_secret_provider` | `invoke("search_secret_provider", { provider, query, near? })` | main | `VaultItem[]`, at most 50. Never a password. |
| `secret_provider_bindings` | `invoke("secret_provider_bindings")` | main | `{ provider, itemId, itemName, address, port, via }[]`, the approvals a person gave in the native dialog. `itemName` is the name a saved credential recorded for the item, or `null`; nothing is read from the vault. `address` is lower case, no brackets, canonical for an IP. `via` is `{ address, port }` (same form) for an approval given through a gateway, `null` for a direct one. |
| `revoke_secret_provider_binding` | `invoke("revoke_secret_provider_binding", { provider, itemId, address, port, via? })` | main | `void`. `via` as listed; absent or `null` names the direct approval. Revoking one that is not there is not an error. |

The Windows column is enforced twice: by the capability files
(`default.json` for main, `session.json` for `session-*`,
`provider-unlock.json` for `provider-unlock-*`) and again in Rust from the
calling window's label, so a capability edited by mistake does not widen it.
The unlock pair answers only the unlock window of that very provider. The
unlock window is granted exactly `core:window:allow-close`,
`dialog:allow-open` (a file picker for a `filePath` box), `allow-ui-language`
and the unlock pair. The main window's `dialog:default` already includes
`dialog:allow-open`, which the add dialog's Browse button uses.

Errors from these commands are plain strings. A provider that is not added
rejects with `provider-removed: <sentence>` (no id: the caller named it). A
No to a native confirmation rejects with `provider-add-cancelled: …` or
`provider-remove-cancelled: …`; the webview treats any
`provider-*-cancelled` as a quiet cancel.

There is deliberately no command that approves an item for a host. An
approval is stored only after Use it in the native dialog a person's connect
shows; neither the webview nor the agent plane can reach it.

`provider` is a provider id: `"bitwarden"` is the only one this version
ships. An unknown or not added id rejects with `provider-removed: …`. As with
the keychain, **no password from a provider is ever returned to the webview**:
there is no command that fetches a login, only the connect paths do, in Rust.

The shell locks a provider after `idleLockMinutes` unused, every provider
when the computer slept or the clock jumped (a timer every 30 seconds that
starts only once a provider is added), and every provider when the app exits.

`VaultItem` is `{ id, name, username, targets, matchesHost }`. `username` is
`string | null`. `targets` are the machines the item's login URIs name, in
the item's order, deduplicated and at most 10, each
`{ scheme, address, port }`: `scheme` is lower case or `null` when the URI
had no `://`, `address` is the host as written with no brackets or user
info, and `port` is a number or `null`. A URI that names no machine (an app
id, a blank or malformed one) is left out. Item names, user names and these
targets reach the webview; passwords do not.

`near` is an optional `{ address, port? }`, the host being edited. With it,
an item matches when one of its targets names the same host, compared with
`normalize_address` (case and a trailing dot ignored, brackets around an IPv6
`near` address dropped), with no DNS and no folding of a short name into a
full one. The scheme and the
provider's own URI match types are ignored. Matching items come first, ranked:

1. Same host and same port, or the target has a port and `near` gives none.
2. Same host, and the target names no port.
3. Same host, another port.

Each group keeps the provider's order, and `matchesHost` is set on every item
in them. The cap of 50 is applied after ranking.

- `query` non-blank: the provider searches the text; matching items come
  first, then the rest.
- `query` blank and `near.address` non-blank: the provider searches the
  address, and only matching items are returned. This is the list a host's
  editor shows before anything is typed.
- Otherwise `[]`, and no process starts.

---

## Discovery, `commands/discovery.rs`

| Command | JS call | Returns |
|---|---|---|
| `start_discovery` | `invoke("start_discovery")` | `void` (idempotent mDNS browse) |
| `stop_discovery` | `invoke("stop_discovery")` | `void` |
| `scan_network` | `invoke("scan_network", { subnets?, allowLarge? })` | `void`, `subnets` is a list of CIDR strings (a bare address means that one address); omit for the safe local interfaces. Named ranges must be private and no larger than a /16, and ranges adding up to more than a /22 need `allowLarge: true`, which the UI sends only after the person confirmed the count. Errors if a scan is already running. |
| `stop_scan` | `invoke("stop_scan")` | `boolean`, true when a scan was running and has been told to stop. No new probes start, the ones in flight are aborted, and the scan ends the usual way with `scan-complete` and the count found so far; hosts it found stay listed. False when nothing was scanning. Closing the window that started a scan, or quitting, stops it too. |
| `deep_probe` | `invoke("deep_probe", { address, port, protocol? })` | `{ protocol: "vnc", securityTypes: number[] }` or `{ protocol: "rdp", rdp: RdpCaps }` |
| `local_subnets` | `invoke("local_subnets")` | `string[]` of CIDRs (VPN/tunnel interfaces excluded) |
| `scan_networks` | `invoke("scan_networks")` | `ScanNetwork[]`: `{ id, name, kind, interface, range, cidrs, addresses, verdict }`, the networks this computer can scan, read from its interfaces and its IPv4 routes. `kind` is `"lan"`, `"vpn"`, `"warp"`, `"routed"` or `"virtual"`, in that order; `verdict` is `"scan"`, `"confirm"`, `"too-large"` or `"public"`. |
| `identify_address` | `invoke("identify_address", { address, port?, first? })` | `DiscoveredHost[]`, what answers at one typed address (VNC on 5900 and 5901, RDP on 3389, Boundary on 5940, SSH on 22, or only `port`). Nothing authenticates. Empty when nothing answered. With `first: true` and no port, a VNC server on 5900 is returned alone as soon as it greets. |
| `wake_host` | `invoke("wake_host", { profileId })` | `void`, note **`profileId`**, not `hostId` |

`deep_probe` dispatches on `protocol`, which the caller passes and the shell
never infers from the port. A port number says nothing about what is behind
it, and sending an RFB handshake at something else is the mistake
`connect_session` already refuses to make. Absent means `"vnc"`, which is
what every caller predating the argument meant. The VNC probe completes the
RFB version handshake and reads the offered security types, closing before it
authenticates. The RDP probe sends a second X.224 negotiation advertising
`PROTOCOL_SSL` alone, which is the only way to learn whether NLA is
*required* rather than merely available.

`scan_network` reads three settings out of the store's KV table, all defaulting
on: `probe_other_services` (names disclosed by MSRPC on 135 and the RDP
certificate on 3389), `probe_rdp` (one extra connection per address, to
3389, without which an RDP-only machine is invisible to the scan) and
`probe_boundary` (one extra connection per address, to 5940, which reads the
`BOUNDARY1 <machine id>` line an unattended Boundary computer answers with
and writes nothing). The mDNS browse also lists Boundary computers from the
`_boundary._udp` record they publish while unattended access is on. All take
the same politeness permit as every RFB probe, so the rate cap stays a cap on
the total rather than becoming one per service.

Results stream as events; these commands do not return hosts.

---

## Sessions, `commands/session.rs`

| Command | JS call | Returns |
|---|---|---|
| `open_session_window` | `invoke("open_session_window", { profileId })` or `{ address, port }` | `string`, the session id the new window will use |
| `connect_session` | `invoke("connect_session", { sessionId? profileId? address, port, acceptSshHostKey? onEvent })` | `SessionConnectOutcome`, see below |
| `disconnect_session` | `invoke("disconnect_session", { sessionId })` | `void` |
| `send_input` | raw body, see below | `void` |
| `set_quality` | `invoke("set_quality", { sessionId, preset })` | `void` |
| `request_resize` | `invoke("request_resize", { sessionId, width, height })` | `void` |
| `refresh_session` | `invoke("refresh_session", { sessionId })` | `void` |
| `set_view_only` | `invoke("set_view_only", { sessionId, viewOnly })` | `void` |
| `boundary_sound` | `invoke("boundary_sound", { sessionId, on })` | `boolean`, false when there is no such Boundary session. Unmutes or mutes its sound; see `boundary-sound` below |
| `boundary_show_display` | `invoke("boundary_show_display", { sessionId, display })` | `boolean`, false when there is no such Boundary session. Asks its computer to show the display with that `id`. True means only that it was asked; the next `boundary-displays` is the answer |
| `send_clipboard` | `invoke("send_clipboard", { sessionId, text })` | `void` |
| `reconnect_now` | `invoke("reconnect_now", { sessionId })` | `void` |
| `release_all_keys` | `invoke("release_all_keys", { sessionId })` | `void` |
| `capture_thumbnail` | raw body, see below | `void` |
| `trust_certificate` | `invoke("trust_certificate", { sessionId, fingerprint, permanent })` | `void` |
| `provide_credentials` | `invoke("provide_credentials", { sessionId, username, password, save })` | `void` |
| `cancel_credentials` | `invoke("cancel_credentials", { sessionId })` | `void` |
| `choose_mac_session` | `invoke("choose_mac_session", { sessionId, share })` | `void`, see `mac-session-choice` below |
| `session_credential_state` | `invoke("session_credential_state", { sessionId })` | `SessionCredentialState`, see below |
| `bind_session_to_host` | `invoke("bind_session_to_host", { sessionId, hostId, saveCredentials })` | `{ credentialsSaved: boolean }`, see below |
| `fullscreen_session` | `invoke("fullscreen_session", { sessionId, fullscreen, monitorIndex? })` | `void` |
| `list_active_sessions` | `invoke("list_active_sessions")` | `ActiveSession[]`, see below |

### `open_session_window`

Accepts `{ sessionId? profileId? address? port? title? protocol? }`. For a
saved host, pass only `profileId`, the shell resolves the endpoint, the
display name and the protocol from the store. For an ad-hoc connect, pass
`address` and `port`, and `protocol` when it is not VNC. A missing
`sessionId` is generated as a uuid. A missing `port` falls back to the
protocol's default port, which the registry answers (5900 or 3389) rather
than a literal in this command.

The window (label `session-<id>`) loads
`index.html?sessionId=…&address=…&port=…&name=…[&profileId=…][&protocol=rdp]`,
which
`readSessionParams()` in `ui/src/hooks/useSession.ts` reads back. **Those query
keys are part of this contract**, the session window connects itself from
them. `protocol` is appended **only when it is not `vnc`**, so every URL an
older build produces still parses and every URL a newer build produces for a
VNC session is byte identical to today's.

For a tab (`asTab: true`) no window is built and the same parameters come
back as `params`, a `SessionTabParams`:
`{ profileId, address, port, name, protocol }`. `protocol` is unconditional
there, being a fresh JSON payload with no legacy readers.

### `connect_session`

Accepts `{ profileId? address, port, sessionId? protocol?
ignoreStoredCredentials? acceptSshHostKey? onEvent }`.

`protocol` is the ad-hoc path: quick connect typed `rdp://box`, so there is
no profile to read it from. The shell resolves the protocol from this
argument, then the profile's `protocol` column, then VNC, so a webview build
that omits the key still invokes successfully. A value this build does not
know is a **hard error with a message for the user**, never a fallback:
falling back to VNC would dial the wrong protocol at an endpoint the user
configured for something else.

`onEvent` is a `Channel` and becomes the binary framebuffer/cursor transport
(see `FRAME_FORMAT.md`). Control events go to the *invoking window*, so this
must be called from the session window, not the library.

Returns a `SessionConnectOutcome`, tagged on `status`:

- `{ status: "started", sessionId }`: the session task is running; progress
  arrives as events. This is the only outcome for a VNC or RDP profile
  without an enabled SSH tunnel, and for an SSH profile whose host key is
  already pinned.
- `{ status: "ssh-host-key-prompt", host, port, keyType, fingerprint, gateway }`:
  an SSH server presented a key we have no pin for (first contact). Show the
  fingerprint; if the user accepts, call `connect_session` again with
  `acceptSshHostKey` set to that fingerprint. No session was spawned.
- `{ status: "ssh-host-key-changed", host, port, expected, actual, gateway }`:
  a pinned key changed. **Hard stop**: there is deliberately no way to accept
  this from the UI; recovery is "Forget saved key" in the Files/host UI,
  exactly as for the SFTP sidecar.

`gateway` says whose key it is. `true` is the tunnel gateway standing in
front of the machine, `false` is the machine itself, which is what a direct
SSH session meets. The dialog needs the difference in words, because trusting
a gateway says nothing about the machine behind it.

For a direct SSH session the key is decided **before** the session spawns, and
only when the endpoint has no pin yet: an unpinned endpoint costs one key
exchange with no authentication behind it (`ssh_transport::check_host_key`), a
pinned one costs nothing and is verified by the session's own connect. Without
that step, first contact surfaced as a disconnect message with no way to
accept it, because an SSH session verifies inside its own run loop.

The tunnel itself is configured per host in the `hosts.ssh_tunnel` JSON blob
(`{ enabled, host, port, user, auth, keyPath }`, camelCase; `auth` is the
Files panel's `"stored" | "key-file" | "agent"`). An empty `host` means "the
profile's VNC address"; an empty `user` means the local username. The SSH
host-key pin store is shared with the Files panel. Secrets never appear in
the blob: `stored` auth reads the profile's saved SSH passphrase/password
from the keychain in Rust.

An RDP session works over the same tunnel with no extra configuration, with
one difference that is deliberate. A tunnel sets `allowInsecure` for VNC,
because the SSH layer already encrypts the path and the classic tunnelled
setup is a loopback-only server offering security type None. It does **not**
for RDP: network level authentication authenticates the *server*, and an SSH
gateway proves the identity of the gateway, not of the Windows machine
reached through it, which may be a different box. An RDP session still does
full TLS and NLA inside the tunnel, and the name used for SNI, the
certificate pin and the Kerberos service name is the address on the profile,
never the loopback endpoint the tunnel hands back.

### SSH session events

Emitted on `session://event` for a session whose protocol is `"ssh"`. The
terminal's *bytes* are not here: they travel on the binary channel as
`msg_type = 3` for the same reason framebuffer rectangles do, because base64
in a JSON envelope costs a third more bytes plus escaping plus a `Value`
allocation per chunk, which a fast-scrolling build log turns into the
bottleneck.

```jsonc
{ "sessionId": "…", "type": "ssh-attached",
  // null for a plain login shell, either because that is what was asked for
  // or because the remote had no multiplexer (an `ssh-notice` says which).
  "multiplexer": "psmux",
  // true ONLY when the attach found a session that was already running, which
  // is the case where the user's work survived a drop. Creating one and
  // reporting `true` would tell the user nothing was lost when it was.
  "resumed": true }

{ "sessionId": "…", "type": "ssh-notice",
  "message": "No terminal multiplexer was found on the remote machine, …" }
```

An `ssh-notice` is a line for the UI's status area, never for the terminal
itself. Writing one into the emulator would corrupt whatever the remote was
drawing.

### `set_quality`

`preset` is a `vnc_core::QualityPreset` with `rename_all = "kebab-case"`:
`"auto" | "high" | "medium" | "low" | "black-and-white"`.

⚠️ The stored `qualityPref` shorthand for black-and-white is `"bw"`, which is
**not** accepted here. The UI maps it in `wireQuality()`.

### `provide_credentials` / `cancel_credentials`

The answer to a `credentials-required` event (PRD/10 §3.4). The session is
**paused inside the handshake** until one of these arrives, it does not fail
the connection and ask afterwards.

Accepts `{ sessionId, username?, domain?, password, save }`.

- `username` is `null` for `kind: "password-only"`; send the typed value for
  `"username-and-password"`.
- `domain` is the logon domain, `null` for every VNC method and for an RDP
  logon with no domain (a local account, or a UPN in `username`). Being
  optional, a webview build that omits the key still invokes successfully;
  that is the whole compatibility story for this command. The shell stores
  the domain and the user separately in the keychain, and folds them back
  into `DOMAIN\user` for the driver. A name that already carries a domain is
  left alone, and so is a UPN: an RDP server accepts `alice@corp.example`
  with an empty domain, and pinning a NetBIOS domain in front of one fails
  against Entra ID and against any forest whose NetBIOS name is not the DNS
  label.
- `save` is the "remember this" checkbox. It does **not** write anything at
  call time: the shell keeps the credential in memory
  (`AppState::pending_credentials`, keyed by session id) and writes it to the
  keychain only when that session reaches `SessionState::Connected`. A password
  the server rejects, a cancelled prompt, a failed connect and a closed session
  all drop the intent unwritten. **A password is never persisted until it has
  been proven to work.**
- On success the shell writes a `StoredCredentials` merged over whatever the
  host already had (so an SSH passphrase, and the other protocol's password,
  survive). For VNC: `vencryptUser`/`vencryptPass` when a username was
  supplied, otherwise `vncPassword`. For RDP: `rdpUser`, `rdpDomain` and
  `rdpPassword`, replaced as a triple rather than merged field by field,
  because the three were proven together and keeping an old domain beside a
  new username would store a credential that has never worked anywhere. It
  also flips the profile's `hasPassword` flag via `save_host`.
- **For RDP, reaching `connected` is not always proof.** With NLA on it is:
  CredSSP either authenticates or the connection fails. With NLA off the
  credentials go out in the Client Info PDU and Windows evaluates them inside
  the session, so the connection completes whether the password was right or
  wrong. The shell therefore holds such an intent past `connected` and
  settles it on the server's own `logon-info` event instead. Every terminal
  state still drops it unwritten.
- An ad-hoc RDP session that asks to be remembered is adopted as a profile
  **with its own protocol**: quick connecting `rdp://box`, ticking remember
  and getting a saved host that says VNC would be a bug, and that profile
  would dial the wrong protocol for ever after.
- **Ad-hoc sessions (no `profileId`) have nowhere to attach a credential.**
  `save: true` is then honoured in memory for the life of the session only, and
  is **not** an error.
- `cancel_credentials` abandons the connection attempt and clears any pending
  intent.

**SECURITY INVARIANT: passwords only travel JS → Rust**, exactly as with
`save_password`. Neither command returns anything, and there is still no
`get_password`.

### `session_credential_state` / `bind_session_to_host`

"Add to saved hosts" on a tab whose session was opened without a saved host
(quick connect, a typed address, Nearby, an agent opening by address), and
"Edit saved host" on a tab whose session already has one. The second calls
`bind_session_to_host` with the host the session already belongs to, which
the shell accepts, so the password the session signed in with can be kept.

Whatever is typed at a session's prompt is also kept in memory
(`AppState::used_credentials`, keyed by session id) whether or not `save` was
ticked. It is marked proven at the same point a `save: true` intent would be
written, dropped when its attempt fails before that, and dropped when the
session ends. It is never written to disk unless `bind_session_to_host` asks.

`session_credential_state({ sessionId })` returns, **camelCase**:

```ts
{ used: boolean; hasUsername: boolean; remembered: boolean }
```

`used` is true only for a credential the server accepted. `hasUsername` says
whether a user name came with it, `remembered` whether "Remember" was ticked.
All three are false for a session that never prompted. Never the secret.

`bind_session_to_host({ sessionId, hostId, saveCredentials })` makes the
session a session of `hostId` from now on. The webview saves the host first
with `save_host`. The shell checks that the host's address and port are the
session's (same normalisation as `find_host_by_address`) and rejects
otherwise, then sets the session's profile id: thumbnails go to the host,
opening the host finds this session rather than dialling another, and the
next `connect_session` reads the host's settings and stored password. The live
connection is not touched. With `saveCredentials: true` and a proven
credential, that credential is merged into the host's stored credentials
exactly as a remembered prompt answer is. Returns `{ credentialsSaved }`.
Broadcasts `host-adopted` on `sessions://event`.

Rejects with `"That saved host no longer exists."`, `"This session has already
ended."` or `"That saved host is for a different address."`.

### `send_input` (raw binary body)

`x-input-seq` is a per-session counter the webview increments on every call,
starting at 1. The shell holds a call until the one numbered before it has
been queued, then lets it through, so the webview may have several calls in
flight and never waits for an answer before issuing the next. Ordering used to
be bought by awaiting each call in turn, and while the webview is drawing that
answer takes around half a second to come back, so a click's release sat
behind its press for that long. A call without the header is queued as it
arrives, which is what an older webview or a test gets. A gap in the sequence
(a call that never arrives) releases the next after a short timeout rather
than wedging input; the shell logs it.

```ts
invoke("send_input", packet /* Uint8Array */, {
  headers: { "x-session-id": sessionId, "x-input-seq": String(seq) },
});
```

Body layout is in `FRAME_FORMAT.md` §"Input events": pointer is
`[u8 0][u16 x][u16 y][u16 mask]` = **7 bytes with no pad byte**, key is
`[u8 1][u8 down][u32 keysym][u32 keycode]` = 10 bytes, release-all is
`[u8 2]` = 1 byte, little-endian, concatenable. A malformed body rejects the
whole invoke and applies nothing.

### `capture_thumbnail` (raw binary body)

```ts
invoke("capture_thumbnail", rgba /* Uint8Array */, {
  headers: {
    "x-session-id": sessionId,
    "x-width": String(width),
    "x-height": String(height),
  },
});
```

The body must be tightly packed, top-down RGBA8888 of **exactly**
`width * height * 4` bytes, or the command errors. Dimensions are capped at
16384. Rust does the downscale and PNG encode. Produce the body with
`WebGLRenderer.readFramebufferRGBA()`, it reads back the frame texture through
an FBO, so rows already come out top-down and must not be flipped.

Two cases are a **silent no-op** (`Ok`, nothing stored), not an error:

- the session has no `profileId` (ad-hoc connect, nothing to attach it to);
- another capture for the same session landed less than 500 ms ago
  (`thumbnail::MIN_CAPTURE_GAP`), so a renderer looping per frame cannot make
  the shell re-encode a PNG per frame.

The host id is resolved from the live session registry, never from the request,
so a session window can only ever write its own host's thumbnail.

On a successful write the shell broadcasts
[`library://thumbnail`](#librarythumbnail--app-wide-json).

### `list_active_sessions`

Every session currently registered **and still live**, entries that are
already unwinding are filtered out (they announce themselves as `ended`
moments later). Returns `ActiveSession[]` (**camelCase**):

```ts
{ sessionId: string; profileId: string | null; address: string; port: number;
  protocol: "vnc" | "rdp" }
```

`profileId` is `null` for an ad-hoc connect. This is the seed for the
Library's connected-machine map; changes after the call arrive as
[`sessions://event`](#sessionsevent--app-wide-json) /
[`sessions://stats`](#sessionsstats--app-wide-json) broadcasts.

---

## Keyboard capture, `commands/capture.rs`

Native shortcut pass-through (PRD/06 §3 Tier 2). Wrapped by typed helpers in
`ui/src/lib/tauri.ts`; prefer those over raw `invoke`.

| Command | JS call | Returns |
|---|---|---|
| `capture_start` | `invoke("capture_start", { sessionId })` | `CaptureStatus` |
| `capture_stop` | `invoke("capture_stop", { sessionId })` | `CaptureStatus` |
| `capture_status` | `invoke("capture_status")` | `CaptureStatus` |
| `capture_permission_granted` | `invoke("capture_permission_granted")` | `boolean`, never prompts |
| `capture_request_permission` | `invoke("capture_request_permission")` | `void`, non-blocking; macOS only |

### `CaptureStatus`

`vnc_input_capture::CaptureStatus`, **internally tagged on `state`,
kebab-case**, the same shape convention as `SessionState`:

```ts
| { state: "active" }
| { state: "inactive" }
| { state: "permission-required" }
| { state: "unsupported"; reason: string }
```

⚠️ **`permission-required` and `unsupported` are returned as `Ok`, not as
rejections.** They are states the UI renders (the Accessibility explainer, the
Wayland/secure-input note), not failures. Only a genuine backend fault rejects.

`unsupported` is not only Wayland: macOS reports it while another process holds
secure keyboard entry, because the event tap then receives nothing. `reason` is
a human-readable sentence, render as text.

### Ownership and auto-release

Capture is global (one hook per process) but owned by one session at a time.

- `capture_start` takes ownership over from another session; it is idempotent
  for the same one.
- `capture_stop` from a session that does **not** own capture is a no-op, not
  an error.
- The shell releases capture without being asked on session-window blur, window
  close/destroy, app exit, and the `Ctrl+Alt+Shift+Esc` global shortcut. Blur
  only *disarms*, focusing the window again re-arms if the user still has
  pass-through switched on. Everything else clears the intent.
- Intercepted keys are injected into the session as `ClientCommand::Key` with
  the XT scancode in `keycode`, i.e. the same path `send_input` uses. They are
  **not** echoed back to the webview.

`capture_request_permission` must only ever be called from an explicit user
action, after the explanation, PRD/06 §3 forbids demanding Accessibility at
launch.

---

## Events

### `credential-store-locked`, a save waiting for the master password

Emitted to every window when a save reached the encrypted credential file
while it was locked. The shell keeps the credential in memory and writes it
when `unlock_credentials` succeeds; the main window asks for the master
password. Payload: `{ "hostId": "…" }`.

### `secret-providers-changed`, a provider changed

Emitted to every window when a provider was unlocked, locked (by hand, by the
idle timer or after a sleep), added or removed, and for each added provider
after the list is loaded, so each window re-reads `secret_providers` rather
than showing the state it last saw. Payload: `{ "provider": "bitwarden" }`.

There is no `secret-provider-locked` event any more. A connect that needs a
locked provider opens the unlock window itself and fails with
`provider-locked`.

### `session://event`, per-session control (JSON)

Emitted with `emit_to(window_label, …)`, so only the session's own window
receives it. **The payload is flat**, `sessionId` sits alongside the `type`
discriminator, there is no nested `event` object.

```jsonc
{ "sessionId": "…", "type": "desktop-resize", "width": 1920, "height": 1080 }
```

| `type` | Extra fields |
|---|---|
| `state-changed` | `state`, `SessionState`, internally tagged on `state`, kebab-case |
| `desktop-resize` | `width`, `height` |
| `desktop-name` | `name`, **untrusted**, render as text only |
| `cursor-position` | `x`, `y` (framebuffer pixels) |
| `clipboard-text` | `text`, **untrusted** |
| `clipboard-notify` | `formats` (u32 bitmask) |
| `bell` |, |
| `certificate-prompt` | `fingerprint`, `subject`, `isChange`, `scheme` (**camelCase**). `scheme` is `"tls"` (VeNCrypt X.509), `"ra2"` (RealVNC RSA) or `"rdp-tls"` (an RDP server's own certificate). It is plumbing, not copy: the UI hands it back to `trust_certificate` unchanged so the pin lands under the key the user actually looked at. One host can serve VNC over VeNCrypt and RDP on 3389 with two unrelated certificates, and sharing one row would mean a certificate approved for one protocol silently vouching for the other. `certificate` is `{ thumbprint, sha256 }` (colon separated hex) for a key that came in an X.509 certificate, and `null` for a bare RA2 key: `thumbprint` is the certificate's SHA-1, which Windows shows as Thumbprint, and `sha256` is the certificate's SHA-256. Both are for matching by eye; `fingerprint` (the SHA-256 of the public key) is still the only value pinned. `previous` is, for a changed key (`isChange`), the fingerprint that was trusted before, in the same colon form as `fingerprint`, so the dialog can show both; `null` on first use. Display only: the answer still names `fingerprint` |
| `credentials-required` | `request`, a `CredentialRequest` (**camelCase**); the session is PAUSED until `provide_credentials`/`cancel_credentials` |
| `mac-session-choice` | `consoleUser`, `canShare`, `canSeparate`. macOS Screen Sharing only, raised when someone else is logged in at the Mac and the host's `macSession` says to ask. The session is PAUSED until `choose_mac_session` (`share: true` asks that person to share their screen, `false` takes a separate session) or `cancel_credentials`. `consoleUser` is the Mac's short account name for that person, **untrusted**, render as text only |
| `mac-session-waiting` | `consoleUser`. The Mac is asking that person to accept. The connect timeout does not run meanwhile; the core gives up after three minutes, and `disconnect_session` withdraws the request. A refusal or that give up arrives as a terminal `state-changed` with `can_retry: false` and a reason that names the person |
| `mac-session-granted` | none. The Mac let the session start, with or without asking anyone |
| `stats` | `stats`, `SessionStats`, fields **snake_case** |
| `error` | `message` |
| `ended` | `durationS`, the session task is fully gone |
| `logon-info` | `domain`, `user`, `remoteSessionId`. RDP only. Who the server says is signed in. Both strings **untrusted**, render as text only |
| `logon-error` | `notificationType`, `notificationData`, `message`. RDP only. The driver derived the sentence, so the UI owns no code table |
| `error-info` | `code`, `symbol`, `message`. RDP only. The server ended the session and said why; `symbol` is the specification's constant name, empty when this build does not recognise `code`, and `code` is always the raw value so a bug report can carry it |
| `redirect` | `target`, `remoteSessionId`. RDP only. Informational: the driver performs the redirect itself, the UI just stops naming the old host |
| `auto-reconnect-armed` | none, deliberately. A fast reconnect is now possible; the cookie itself is a bearer secret and never crosses IPC |
| `license-warning` | `message`. RDP only |
| `audio-format` | `sampleRate`, `channels`. Emitted once, and again only when the server changes format, never per packet |
| `boundary-sound` | `available`, `allowed`, `on`. Boundary only, sent when the computer first says and on every change. `available`: the computer sends sound and this build plays it (Windows and macOS). `allowed`: the person there lets this helper hear it. `on`: unmuted here. Every session starts muted, and while muted the computer captures and sends nothing. A computer whose support app predates sound never sends it, and the toolbar shows no sound button |
| `boundary-displays` | `shown`, `displays` (`[{ id, name, x, y, width, height, primary }]`). Boundary only. A Boundary computer sends one display at a time, so this is a list to choose from and never a layout to crop: `shown` is the `id` of the one in the picture. Sent when first known, on every change, and as the answer to every `boundary_show_display`, including one that could not be done, where `shown` is unchanged. The main display is first. `x` and `y` are on that computer's own desktop and may be negative; `width` and `height` are the display's own size, and the picture may be smaller. A switch to a display of another size is followed by a `desktop-resize`. An `id` names a display only until the next empty list: a remembered choice goes by `name`, size and position. An empty `displays` takes the list back (the link was lost), and then `shown` means nothing. `name` comes from the other computer and is **untrusted**, render as text only. Never sent by an older computer, nor in a session where the person there chose what to share. A window that may have missed it finds the last one under `displays` in the answer of `boundary_permission` |

**Unknown `type` values must be ignored.** The webview's handler already ends
in a `default: break`, so a shell emitting an event a given UI build predates
does nothing, silently and correctly. That is what lets the shell and the UI
ship a new event in separate commits, and it is stated here rather than left
as an accident. The mirror image is also safe: a new `case` arm never fires
against an old shell.

**Audio samples are not here and never will be.** A JSON array of PCM is the
audio equivalent of shipping a whole framebuffer across IPC. What the UI is
told is the *format*; the samples go to the audio device.

`SessionState` variants (tag `state`): `idle`, `resolving`, `connecting`,
`authenticating` + `method`, `negotiating`, `connected`, `reconnecting` +
`{ attempt, next_retry_ms, reason }`, `disconnected` + `{ reason, can_retry }`.
The inner field names are snake_case.

`authenticating`'s `method` is a **stable identifier the UI maps to its own
copy**, not a sentence to display. For RDP the three values are `nla-ntlm`
(CredSSP with NTLMv2, all a phase 1 or phase 2 build can produce), `tls`
(the `allow-fallback` policy fired and there is no network level
authentication) and `nla-kerberos` (reserved, phase 3). The same three tokens
go in the history table's `securityType` column and in the log lines, so
there is one vocabulary rather than two. VNC keeps its own descriptive
strings. An unrecognised value falls back to the UI's generic "the server's
method" copy rather than to a blank.

`SessionStats`: `rtt_ms`, `throughput_bps`, `throughput_up_bps`, `fps`,
`decode_ms`, `bytes_received`, `bytes_sent`, `rects_decoded`,
`current_encoding`, `jpeg_quality`. The `*_up`/`_sent` pair is the TX mirror
of the RX numbers: `bytes_sent` is cumulative bytes written to the transport
(plaintext side, same layer as `bytes_received`) and `throughput_up_bps` the
TX bits/sec over the 1 s stats tick.

`CredentialRequest` (`vnc_core::CredentialRequest`, camelCase):

```ts
{
  method: string;            // "VNC Authentication", "VeNCrypt (X509Plain)", untrusted text
  kind: "password-only" | "username-and-password";   // kebab-case
  attempt: number;           // 1-based; > 1 means the previous answer was rejected
  error: string | null;      // why the previous attempt failed, untrusted text
  truncatesPassword: boolean;// DES methods truncate to 8 chars; the UI MUST warn
  usernameHint: string | null;
}
```

The prompt must render **above** the connecting overlay, the handshake is
still in `authenticating`, so that scrim is up while the dialog is showing.

**Cursor shapes are not here.** They arrive as binary `msg_type = 2` on the
`connect_session` channel. There is no `cursor-update` JSON event.

### `sessions://event`, app-wide (JSON)

Session lifecycle, broadcast with `emit` (every window) **in addition to** the
per-window `session://event` above, so the Library can track which machines
are connected without owning any session window. Flat payloads on a `type`
discriminator, top-level keys **camelCase**:

| Payload | When |
|---|---|
| `{ type: "started", sessionId, profileId, address, port, protocol }` | `connect_session` registered the session (`profileId` is `null` for ad-hoc) |
| `{ type: "host-adopted", sessionId, profileId, address, port, protocol }` | an ad-hoc session just gained a host profile, because it asked to be remembered or through `bind_session_to_host`; the Library re-reads its host list on it, and the tab holding the session becomes that host's |
| `{ type: "state", sessionId, state }` | every state change; `state` is **only the kebab-case tag** (`"connecting"`, `"connected"`, `"reconnecting"`, `"disconnected"`, …), never the full `SessionState` object |
| `{ type: "ended", sessionId }` | the session task is fully gone and its registry entry removed |

Seed initial state with [`list_active_sessions`](#list_active_sessions), anything broadcast before the listener registered is lost.

### `agent://event`, app-wide (JSON)

Who is driving a machine, broadcast with `emit` (every window) so a pane can
show an agent badge and a take-the-wheel control without owning the socket the
agent is on. Flat payloads on a `type` discriminator, top-level keys
**camelCase**, and an unknown `type` must be ignored, exactly as for
`sessions://event`.

| Payload | When |
|---|---|
| `{ type: "plane", enabled, socket, error? }` | the agent plane was switched on or off. `socket` is the unix socket's path, or `null`. `error` is present only when it was asked to start and could not |
| `{ type: "attached", sessionId, attachmentId, client }` | an agent attached to that session over `dvvp.v1`. `client` is the name the agent gave in `hello`, e.g. `"dvv"`, and it is **untrusted text**: render it as text, never as HTML |
| `{ type: "lease", sessionId, attachmentId, client, held, phase, holderKind, holderLabel, humanTookOver, revoked, inflight, attached, lease }` | the session's shared lease moved: an agent or a person took it, let it go, or lost it to a timer |
| `{ type: "detached", sessionId, attachmentId? }` | the agent let the session go, or the session ended |
| `{ type: "counts", agentsConnected, sessionsDriven, sessionsLive }` | one of those three numbers moved. **On change only, never on a timer**, and never repeated with the same three values |
| `{ type: "requests", requests: [{ sessionId, attachmentId, agent, reason, address, askedAt, freesAt }], muted: { until, untilIdle, waiting } | null, personIdleMs }` | the list of agents waiting for machines a person is using changed, or a second went by while it is not empty. One list for the whole app; `agent` and `reason` are **untrusted text**. Answered with `agent_request_answer`, `agent_requests_mute` and `agent_requests_unmute`, and seeded with `agent_requests` |

The `lease` payload is the one a pane renders. There is one per session, not
one per attachment: the shell keeps one lease per session that every agent
connection and the person at the window share (`src/agent/control.rs`), ticks
it twice a second, and emits this when it moves. Its fields are:

| Field | Meaning |
|---|---|
| `held` | somebody holds the control lease on this session right now |
| `attachmentId` | the attachment holding it when an agent does, otherwise `null` |
| `client` | the holding attachment's client name, or `null`. **Untrusted text** |
| `phase` | `"free"`, `"held"`, `"held-grace"`, `"preempt-pending"` or `"handing-over"` |
| `holderKind` | `"agent"`, `"human"`, `"admin"` or `null`. A person taking over is `"human"` from their first input |
| `holderLabel` | display name of the holder, or `null`. **Untrusted text** |
| `humanTookOver` | true while a PERSON has the machine. It ends when they stop: agents may have it again 20 s after their last input |
| `revoked` | the person at a Boundary computer took the helper's tools back; every command from an attachment on it is refused until they allow them again |
| `inflight` | zero or more command kinds the holding agent has on the wire right now, e.g. `["pointer"]`. Coalesced: a drag of two hundred pointer events is one payload, not two hundred |
| `attached` | how many agent attachments are on the session |
| `lease` | the full status: `holder` (`kind`, `label`, `since` as unix ms, `heldForMs`, `idleForMs`), `queue` (`kind`, `label`, `waitingMs`), `changesInMs` (when it changes hands by itself if the holder sends no input), and `timers` |

Use, for these timers, is input and nothing else: an agent's pointer event or
key press through `limb.command`, and a person's key or button through
`send_input`. Focusing a pane, a bare pointer move, a status call and a screen
read are not use. An agent holder loses the lease after 30 s with no input, or
8 s after another agent starts waiting; a person holder after 20 s.

The `counts` payload is what a status bar reads, and only the shell knows all
three of its numbers:

| Field | Meaning |
|---|---|
| `agentsConnected` | distinct CLIENTS connected right now, over any transport this plane serves. Not attachments: one agent holding four limbs is `1`. A connection counts from its `hello` (a connection that has not said hello can do nothing at all) until it ends, however it ends |
| `sessionsDriven` | sessions an agent HOLDS the control lease on right now, which is `held` plus a `holderKind` of `"agent"`. Attached and idle is **not** driving, and a person taking the wheel drops this without dropping `agentsConnected` |
| `sessionsLive` | every live session in the registry, agent driven or not, so a person reads "3 of 11" rather than a bare "3". Truthful with the plane switched off, when the other two are `0` |

The same three fields sit on `agent_status`, with the same names, so a window
seeds the bar from the command on mount and follows this payload after that.
A session ENDING emits one of these; a session being **opened** does not, since
the plane is not on that path. Re-seed from `agent_status` on
`sessions://event` `{ type: "started" }`.

**The lease itself lives in the agent's process, not here.** `agent-lease` runs
inside `dvv`, so the shell renders what the holder reported and keeps no second
opinion about it. The one thing the shell decides on its own is the revocation:
`agent_take_the_wheel` sets `revoked`, and a revoked attachment cannot report
itself back into the wheel.

Seed initial state with `agent_status`; anything broadcast before the listener
registered is lost.

### `agent_status` / `agent_take_the_wheel`, `commands/agent.rs`

```jsonc
// invoke("agent_status")
{ "enabled": true,                                  // is the socket really there
  "socket": "/Users/…/DeskVNCViewer/agent.sock",    // or null
  // The absolute path of the `dvv` that shipped inside this app bundle, or
  // null. See below.
  "binary": "/Applications/DeskVNCViewer.app/Contents/MacOS/dvv",
  "attachments": [ /* one `lease` shaped payload per attached session */ ],
  // The status bar's three numbers, flat, exactly as the `counts` event
  // spells them. Zero and zero with the plane off; `sessionsLive` is
  // truthful either way.
  "agentsConnected": 1,
  "sessionsDriven": 0,
  "sessionsLive": 3 }

// invoke("agent_take_the_wheel", { sessionId })
// -> null. Idempotent: taking the wheel of a machine no agent is driving is
//    an ordinary success.
```

`agent_take_the_wheel` is a revocation and not a request, with no grace window.
The session itself is untouched: a revoked agent that had a build running does
not take the build with it.

**`binary`** is the agent binary the connect instructions name, and it really
ships: `scripts/package-macos.sh` builds `dvv` and copies it into
`DeskVNCViewer.app/Contents/MacOS/dvv`, beside the main executable, where it is
signed with the same identity, notarized in the same submission and deleted
with the app. The path is derived from `std::env::current_exe()` and never
composed from a guess, so it is correct wherever a person dragged the bundle,
including a second copy on an external disk.

It is **`null` in a development build**, which has no bundle. That is the
honest answer and not a gap: `target/debug/dvv` does sit beside
`target/debug/deskvncviewer`, but the instructions this path appears in are
about an installed app. Render a placeholder when it is null, and never print
the placeholder as if it were a path.

### `agent_register_with_claude`, `commands/agent.rs`

One button, no line to paste. It runs

```
claude mcp add --scope user deskvnc -- <binary> mcp --stdio
```

as an argv array and never through a shell, so a bundle path with a space in it
works and cannot become anything the shell would act on. The child is bounded
at 20 seconds and killed if it overruns. Both pipes are drained while it runs.

```jsonc
// invoke("agent_register_with_claude")
{ "status": "registered",
  "claude": "/opt/homebrew/bin/claude",
  "argv": ["mcp", "add", "--scope", "user", "deskvnc", "--", "/Applications/…/dvv", "mcp", "--stdio"] }

{ "status": "already-registered", "claude": "/opt/homebrew/bin/claude" }

// Claude Code is not installed, or not anywhere this app can see it. `looked`
// is every path that was tried, in order, so the modal can show the search
// rather than assert a negative.
{ "status": "claude-not-found", "looked": ["/usr/bin/claude", "…"] }

// A dev build. There is no bundled `dvv` to register, and `binary` is null for
// the same reason.
{ "status": "no-binary" }

// `claude` ran and refused. `stderr` is its own words: UNTRUSTED TEXT, render
// it as text and never as HTML. `code` is null when the spawn itself failed.
{ "status": "failed", "claude": "…", "code": 1, "stderr": "…" }

{ "status": "timed-out", "claude": "…", "seconds": 20 }
```

Switch on `status`, which is kebab-case like every other discriminator here,
and treat an unknown one as a failure worth showing rather than a success.

`claude` is looked for on `PATH` first and then in the locations the published
installers use (`~/.claude/local`, `~/.local/bin`, the bun/volta/npm prefixes,
`/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`). A GUI app on macOS inherits
launchd's `PATH` and not a person's shell profile, which is why the second half
of that list exists, and why the child is given a `PATH` with those directories
on it: Claude Code's npm build is a script that has to find `node`.

### The agent plane's socket, `dvvp.v1`

Off by default. The app-setting key is **`agent_plane_enabled`**, read the same
way as `allow_multiple_sessions_per_host`: only `"true"`, `"1"`, `"yes"` or
`"on"` switch it on, and anything else is off. Writing it through
`set_app_setting` takes effect at once, binding or unlinking the socket without
a restart. **With it off there is no socket, no task and no file.**

The socket is a unix domain socket at
`~/Library/Application Support/DeskVNCViewer/agent.sock` on macOS,
`$XDG_RUNTIME_DIR/deskvncviewer/agent.sock` on Linux, mode `0600`. Note that
this is the product-name directory, not `app_data_dir()`'s bundle-identifier
one: it is the path `dvv doctor` prints. There is no TCP listener and no
feature flag for one.

Its framing and verbs are `PRDAgentPlug/04 §2` and the code is
`src-tauri/src/agent/`. It is **not** part of the webview contract and no
webview reaches it. Two things about it belong here because they are the same
vocabularies this document already defines:

* Every message is an 8 byte envelope, `[u8 msg_type][u8 flags][u16
  reserved][u32 len]`, little endian, then `len` bytes. `msg_type` 0 is one
  JSON-RPC 2.0 message; 1 to 4 are `FRAME_FORMAT.md`'s lanes and **are not
  carried in this build**. An unknown `msg_type` is ignored, as everywhere else.
* `limb.command` carries one `ClientCommand` as `{ "kind": … }`, hand-decoded in
  `src-tauri/src/agent/wire.rs` for the reason `ClientCommand` does not derive
  `Serialize`: a new variant has to be a decision rather than a silent drop.
  `provide-credentials`, `cancel-credentials` and `trust-certificate` are
  refused by name and always will be. Answering a credential or a certificate
  prompt is a person's act, in this application.
* **Pixels ride on the control lane, as the answer to `screen.read`.** The
  binary lanes are not built and a push lane would be the wrong shape anyway:
  `dvv`'s session source is synchronous request and reply over one blocking
  socket, with no reader task a push could arrive on. So a frame is a reply,
  with the encoded image base64 in `observation.image.base64` beside the
  `observation.image.space` that says how to turn a pixel of it back into a
  framebuffer coordinate. The encoded image is capped so the reply fits the
  8 MB envelope; over it the call is **refused** with `IMAGE_TOO_LARGE` and no
  smaller image is substituted.

#### Perception on `dvvp.v1`

Off unless asked for. `limb.attach` takes `perceive`, which is `false` (the
default), `"damage"` or `true`/`"frames"`:

| `perceive` | what is allocated | what is put on the person's session |
|---|---|---|
| absent or `false` | nothing | nothing |
| `"damage"` | a rectangle log | nothing |
| `true` / `"frames"` | a framebuffer mirror, `width * height * 4` bytes | the `03 §3.4` order: `SetQuality(high)` then `Refresh` on VNC, `Refresh` elsewhere |

**A mirror changes the session a person may be watching**, and that is why it
is opt in. On VNC the preset moves to High because that is the only preset
which clears `allow_h264` without dropping the session to a palette, and a
mirror fed an H.264 rectangle holds stale pixels in exactly the region that is
moving with no error anywhere. `limb.detach` puts the preset back and reports
which one in `qualityRestored`; so does switching the plane off.

`limb.attach` and `limb.status` both carry a `perception` object:

```jsonc
{ "mirror": true,      // a framebuffer mirror exists for this session
  "frames": false,     // …and every tile has been painted, so a read can answer
  "priming": true,     // the refresh is on the wire and has not landed
  "size": { "width": 1920, "height": 1080 },
  "bytes": 8294400,
  "geometryGeneration": 1,
  "h264Rects": 0,      // non-zero means the renegotiation did not take
  "negotiated": ["set-quality", "refresh"],   // what was sent, or `wouldNeed`
  "restoreOnDetach": "auto",
  "why": "…" }         // present whenever `frames` is false
```

`screen.read` takes `{ sessionId, kind?, rect?, longEdge?, scale?, margin?,
format?, jpegQuality?, stale?, generation? }`. `kind` defaults to `"change"`, a
crop around what moved, chosen from the damage rect **list** and never from its
bounding box; the others are `"frame"` (downscaled, long edge 1456 by default)
and `"region"` (native resolution, scale exactly 1.0). It answers either
`{ "unchanged": true, "geometryGeneration": n }`, which is an answer and not an
error, or `{ "unchanged": false, "observation": … }` where the observation is
`agent-perception`'s `FrameObservation` plus `image.base64`.

`screen.damage` takes `{ sessionId }` and answers `{ rects, bounds, space,
updates, dropped, geometryGeneration, quiet }`. An empty list is **not**
evidence the screen is still.

Capabilities are checked per connection and split: `screen.read` needs
`capture`, `screen.damage` needs `view`, and holding `view` never implies
`capture`. A client may narrow its own set by passing `capabilities` to
`hello`; it can never widen it. Refusals are tagged for branching:
`PRIMING` (transient, wait and read again), `STALE_REGION` (not transient, the
session is still sending H.264), `NO_MIRROR`, `BUDGET_REFUSED`,
`NO_FRAMEBUFFER`, `OUT_OF_BOUNDS`, `GEOMETRY_CHANGED`, `IMAGE_TOO_LARGE` and
`MISSING_CAPABILITY`.

### `sessions://stats`, app-wide (JSON)

Broadcast with `emit` once per stats tick (1 Hz per connected session), in
addition to the per-window `stats` event:

```jsonc
{ "sessionId": "…", "profileId": "…|null", "address": "…", "port": 5900,
  "protocol": "vnc",
  "stats": { /* full SessionStats, fields snake_case, see above */ } }
```

Top-level keys are **camelCase**; the `stats` object keeps its snake_case
fields, exactly as in `session://event`.

### `library://live-previews` / `library://preview`, app-wide (JSON, webview-emitted)

The live-tile-preview pair. Unlike everything above, **both are emitted from
JS** (`emit` in `@tauri-apps/api/event`), the shell never sends them; it only
grants `core:event:default` so they can cross windows. Constants and payload
types live in `ui/src/state/SessionsContext.tsx`.

- `library://live-previews`, `{ enabled: boolean }`. The Library broadcasts it
  when the "Live previews" toggle flips. The persisted source of truth is the
  app-setting key **`livePreviews`** (`"1"` / `"0"`, default off, PRD/03 §3.1)
  via `get_app_setting`/`set_app_setting`; session windows read the setting
  once at startup (they have `allow-get-app-setting` for exactly this) and
  follow this event thereafter.
- `library://preview`, one downscaled frame from a session window's publisher
  (`ui/src/hooks/useLivePreview.ts`, ~2 fps while enabled + connected):

  ```jsonc
  { "sessionId": "…",
    "key": "…",          // profileId, or "discovered:<address>:<port>", // the same key the thumbnail store uses
    "address": "…", "port": 5900,
    "dataUrl": "data:image/jpeg;base64,…",   // ≤360 px wide
    "width": 360, "height": 225 }
  ```

  The publisher must never run while a credential/certificate prompt is up
  (PRD/03 §3.2, a login screen must not leak onto a Library tile), and the
  Library must accept only `data:image/…` URLs from this event before putting
  one in an `<img src>`.

### `capture://event`, app-wide (JSON)

```jsonc
{ "status": { "state": "active" }, "sessionId": "…" }
```

Emitted with `emit` (not `emit_to`) so every window's capture indicator agrees.
`sessionId` is the session the change concerns, or **`null` for a broadcast
force-release** (the `Ctrl+Alt+Shift+Esc` escape hatch, focus moving to a
non-session window, app exit). A `null` + `inactive` payload means "capture was
taken away from whoever had it", the UI must flip its own pass-through toggle
back off on that, or it will claim pass-through is on while nothing is grabbed.

`status` is the same `CaptureStatus` the commands return.

### `library://thumbnail`, app-wide (JSON)

```jsonc
{ "hostId": "…", "capturedAt": 1753747200 }
```

Emitted with `emit` (not `emit_to`) after `capture_thumbnail` writes a PNG: the
session that captured it lives in its own window, and the Library that has to
repaint the tile lives in another. `capturedAt` is unix seconds and matches the
host's new `thumbnailAt`.

The Library keeps tile images in a per-host cache, so on this event it must
**revoke the old blob URL, drop the cache entry and re-read `get_thumbnail`**, and also move that host's `thumbnailAt`, since a host that never had a
thumbnail would otherwise never ask for one. See
`ui/src/state/HostsContext.tsx`.

### `discovery://event`, app-wide (JSON)

`vnc_discovery::DiscoveryEvent` is an externally-tagged Rust enum
(`{"Found":{…}}`) whose host struct has no stable id and uses `IpAddr` /
`SystemTime` field types. The shell **normalizes** it in
`commands/discovery.rs::event_json`; the webview only ever sees this shape:

| Payload | Meaning |
|---|---|
| `{ type: "found", host }` | new host |
| `{ type: "updated", host }` | details changed |
| `{ type: "lost", id }` | host gone (mDNS removal / TTL), **or absorbed into another row**, see de-duplication below |
| `{ type: "scan-progress", done, total }` | Rust's `scanned` is renamed `done` |
| `{ type: "scan-complete", found }` | `found` = servers discovered |
| `{ type: "error", message }` | non-fatal |

`host` is a `DiscoveredHost`:

```ts
{ id, name, address, port, osHint, serverHint, securityHint,
  security, securityTypes, source, mac, alternateMacs, nameSource,
  protocol, rdp, savedHostId }
```

- `id` is `"<address>:<port>"`, derived, because `lost` carries only an
  address and port.
- `osHint` is `macos` | `windows` | `linux` | `qemu` | `unknown`; cosmetic
  only. It is **proof first, guess second**: when `nameSource` is one of the
  three Windows-only services it is `windows` outright, and only otherwise does
  it fall back to sniffing substrings out of `serverHint`/`name` (which is what
  used to mislabel a Windows box running TigerVNC as Linux).
- `nameSource` is which rung of the resolution ladder produced `name`, or
  `null`. One of:

  | `nameSource` | Proves Windows? |
  |---|---|
  | `netbios` | **yes**, NetBIOS node status, UDP 137 |
  | `msrpc-epm` | **yes**, MSRPC endpoint mapper, TCP 135 |
  | `rdp-cert` | **yes**, the RDP certificate `CN`, TCP 3389 |
  | `mdns-ptr` | no, Avahi answers it on every Linux desktop |
  | `llmnr` | no, `systemd-resolved` implements it too |
  | `reverse-dns` | no, that is the DHCP server talking |
  | `null` | no, the name came from the mDNS `_rfb._tcp` browse, or there is no name |

- `mac` is the primary MAC and `alternateMacs` the rest (usually `[]`). A
  dual-homed machine is **one row with one MAC per adapter**, and Wake-on-LAN
  may need either, so nothing is dropped when two rows are collapsed.
- `security` is `verified` | `unverified` | `unencrypted` | `unknown`, derived
  from `securityTypes`. Only a `deep_probe` fills `securityTypes`, so an
  un-probed host is `unknown`, never optimistically "secure".
- `protocol` is `"vnc"`, `"rdp"` or `"boundary"` and says what answers on
  **this row's port**, not what the machine runs. A machine running both produces two
  rows; joining them is the interface's job, not the registry's.
- `boundaryId` is the 64 character machine ID a Boundary row gave, `null` on
  every other row. The UI connects to `id@address` on the row's port, so the
  key is pinned. A Boundary row's `security` is `verified` when it has one.
- `rdp` is what the X.224 negotiation learned, `null` for a VNC row:

  ```ts
  { tls, nla, nlaRequired: boolean | null, gfx, extendedClientData,
    restrictedAdmin, redirectedAuth, standardOnly,
    failureCode: number | null, selectedProtocol }
  ```

  `nlaRequired` is nullable because one negotiation cannot answer it. A
  server that permits both TLS and NLA selects the stronger, which proves NLA
  is *available* and says nothing about whether TLS alone would have been
  refused; learning that needs the on-demand `deep_probe`. `null` means "not
  asked", and an unprobed host must read that way rather than as an
  optimistic `false`. `standardOnly` marks a server that offered no
  `rdpNegData` at all, so it speaks only standard RDP security, which this
  client does not support: such a host is listed and marked rather than
  hidden, because "there is an RDP server here that this client cannot talk
  to" is more useful than silence.

  Note what is deliberately **not** in there: a TLS version. The probe never
  completes a handshake, so the only honest way to learn that a server tops
  out at TLS 1.1 is to fail a connection to it.
- `savedHostId` is always `null` from the shell; the UI de-dupes discovered
  entries against its own host list.
- `name` / `serverHint` are **server-derived and untrusted**, text only.
- A scanned host is emitted the moment its banner is read, so its first
  `found` usually has `name` equal to the address and `mac`/`nameSource`
  `null`. Hostname resolution (mDNS PTR / reverse DNS / NetBIOS / LLMNR /
  MSRPC / RDP certificate) runs alongside the scan and lands ~0.5 s later as an
  `updated` event on the **same `id`**, which is where `name`, `mac` and
  `nameSource` typically appear. Hosts on locked-down firewalls answer none of
  it and keep showing their address.

**One machine is one row, and a row can disappear into another.** Everything is
de-duplicated by `vnc_discovery::HostRegistry` before it is emitted. A late
name is what reveals that two already-listed rows are one dual-homed machine
(wired + wireless, two addresses, two MACs, one name), and collapsing them
emits **two events for one sighting, in order**:

1. `{ type: "lost", id }` for the absorbed row, then
2. `{ type: "updated", host }` for the survivor, which **keeps the `id` it
   already had**, the tile the user is looking at is never deleted and
   re-added, and inherits the other row's address and MAC.

So a `lost` is not necessarily a machine going away; treat it purely as "remove
this id from the list".

### `discovery://scan-complete`, app-wide (JSON)

Payload is `string | null`: an error message, or `null` on success. Emitted
once when a `scan_network` run finishes or is stopped, in addition to the
`{ type: "scan-complete" }` event above.

---

## File transfer, `commands/files.rs`

SFTP sidecar (PRD/08 §2.1): a **second** connection to the same host over SSH,
independent of the VNC session, because there is no interoperable RFB file
transfer. Commands live on the session window only.

| Command | JS call | Returns |
|---|---|---|
| `files_probe` | `invoke("files_probe", { host, port? })` | `boolean`, never rejects; `port` defaults to 22 |
| `files_connect` | `invoke("files_connect", { sessionId, config, acceptHostKey? })` | `ConnectOutcome` |
| `files_disconnect` | `invoke("files_disconnect", { sessionId })` | `void` |
| `files_status` | `invoke("files_status", { sessionId })` | `FilesStatus` |
| `files_home` | `invoke("files_home", { sessionId })` | `string` |
| `files_list` | `invoke("files_list", { sessionId, path })` | `RemoteEntry[]` |
| `files_mkdir` | `invoke("files_mkdir", { sessionId, path })` | `void` |
| `files_remove` | `invoke("files_remove", { sessionId, path, recursive? })` | `void` |
| `files_rename` | `invoke("files_rename", { sessionId, from, to })` | `void` |
| `files_upload` | `invoke("files_upload", { sessionId, localPaths, remoteDir })` | `string[]`, one transfer id per path |
| `files_download` | `invoke("files_download", { sessionId, remotePaths, localDir })` | `string[]` |
| `files_cancel` | `invoke("files_cancel", { sessionId, transferId })` | `boolean`, false if the id is already finished |
| `files_local_home` | `invoke("files_local_home")` | `string` |
| `files_local_list` | `invoke("files_local_list", { path? })` | `LocalEntry[]` |
| `files_local_mkdir` | `invoke("files_local_mkdir", { path })` | `void` |
| `files_local_rename` | `invoke("files_local_rename", { from, to })` | `void` |
| `files_local_remove` | `invoke("files_local_remove", { path, recursive? })` | `void` |

The `files_local_*` commands exist because the **fs plugin is deliberately not
enabled** (PRD/08 §4). They take absolute paths only, refuse a filesystem root,
and the paths come from the native dialog or from a listing the user navigated
to, never from a remote directory listing.

### `files_connect`

`config` is a `FilesConnectRequest`:
`{ host, port? username, auth? keyPath? profileId? defaultRemoteDir? conflict? password? remember? rememberName? }`.

- `auth` is `"stored" | "key-file" | "agent"` (default `"stored"`).
- **SECURITY INVARIANT: no stored secret is ever part of `config`.** The
  webview picks an auth *kind*; the passphrase/password is read from the
  keychain inside `files_connect` on a blocking thread. `vnc_files::SshAuth`
  implements `Deserialize` but **not** `Serialize`, so it cannot travel back
  out. The one exception travels JS to Rust only: `password`, typed by the
  person into the panel's login form after a `login-needed` outcome. It signs
  in as `username` whatever `auth` says, is redacted in `Debug`, and is wiped
  when dropped. `remember: true` saves that login for the host once it worked
  (below).
- **A saved VNC or RDP host (issue #135).** When `profileId` names one at
  `host` (the dialled address check), Rust works out the host's SFTP target
  itself from its `sshTunnel` blob (`tunnel::files_route`): the port is
  `files.port`, else the tunnel's port when the tunnel's SSH server is the
  host itself, else 22. A `port` other than that drops the profile, and the
  connect goes on with no saved secret and no tunnel, as an address mismatch
  does. The blob's optional `files` object,
  `{ port?, auth: "password" | "key-file" | "agent", keyPath?, credentialId? }`,
  is the host's Files login; its user name and its password or key
  passphrase are `sftpUser` / `sftpPassword` in the host's credential entry,
  and `credentialId` names a saved credential instead (one kept in a password
  manager is checked against `host`, `port` and the gateway below). With a
  `files` login Rust ignores `auth`, `keyPath` and `username` from the
  webview. `remember` with a non blank `rememberName` (what the panel
  sends) makes a `password` kind saved credential of that name holding the
  typed user name and password, exactly as `save_saved_credential` would
  (while the encrypted file is locked the row is saved and the password waits
  for the unlock), and sets `files` to `{ auth: "password", credentialId:
  <its id> }`, keeping `files.port` and the rest of the blob. `remember`
  without a name (an older webview) writes `sftpUser` / `sftpPassword` and
  sets `files.auth` to `"password"` with no `credentialId`. Neither counts
  toward `hasPassword`. Nothing is saved when the host's `files.credentialId`
  names a credential kept in a password manager: that link is kept, and
  `canRemember` is false.
- **Through the tunnel.** When that host's tunnel is enabled and its SSH
  server is another machine, the sidecar dials the gateway with the tunnel's
  own login and runs its SSH connection to `host:port` inside a
  `direct-tcpip` channel from there. The far machine's host key is still
  pinned under its own `host` and `port`; an unknown gateway key comes back
  as `host-key-prompt` for the gateway first.
- An empty `username` means "the same user as this machine".
- `conflict` is `"resume" | "skip" | "overwrite" | "rename"` (default
  `"resume"`, the only policy that satisfies "an interrupted transfer resumes
  rather than restarting").

`ConnectOutcome` is internally tagged on **`status`**, kebab-case:

| `status` | Fields | Meaning |
|---|---|---|
| `connected` | `host`, `port`, `username`, `home` | ready |
| `host-key-prompt` | `host`, `port`, `keyType`, `fingerprint` | first contact, show the fingerprint, then call `files_connect` again with `acceptHostKey` set to it |
| `host-key-changed` | `host`, `port`, `expected`, `actual` | **hard stop**; `acceptHostKey` cannot override it |
| `login-needed` | `host`, `port`, `username`, `reason`, `detail`, `canRemember` | nothing saved signs in (`reason: "none-saved"`, the SSH agent was tried and could not) or the login was refused (`"refused"`). Ask for a user name and password and call `files_connect` again with `password` set; `canRemember` says `remember` will be honoured (false for an address that is not a saved VNC or RDP host's own, and for a Files login on a password manager credential). Only a person's connect returns it; an agent's sidecar never prompts |

A connect that cannot reach SSH at all fails with a sentence naming the
endpoint (and the gateway, through a tunnel) rather than a bare socket error.

Host-key pins live in `<appData>/ssh_host_keys.json`
(`vnc_files::HostKeyStore`, camelCase), the SSH analogue of the `cert_pins`
table used for TLS TOFU.

`FilesStatus` = `{ connected, host, port, username, home, activeTransfers, queueLimit }`.

`RemoteEntry` = `{ name, path, isDir, size, modified, mode, isSymlink }`, **server-supplied and untrusted**, render as text. `LocalEntry` is the same
minus `mode`.

### `files://event`, per-session transfer progress (JSON)

Emitted with `emit_to(window_label, …)` like `session://event`, with the same
flat shape: `sessionId` sits alongside a kebab-case `type` discriminator.

```jsonc
{ "sessionId": "…", "type": "progress", "id": "…", "transferred": 5242880,
  "total": 10485760, "bytesPerSec": 1048576.0 }
```

| `type` | Extra fields |
|---|---|
| `started` | `id`, `name`, `total`, `direction` (`"upload" \| "download"`) |
| `progress` | `id`, `transferred`, `total`, `bytesPerSec`, throttled to ~10/sec per transfer |
| `completed` | `id` |
| `failed` | `id`, `error` |
| `cancelled` | `id` |

Exactly one terminal event (`completed`/`failed`/`cancelled`) per `id`. At most
3 transfers run at once; files inside one folder tree run sequentially.

---

## Remote shell, `commands/ssh.rs`

A PTY over the **same SSH carrier** as the SFTP sidecar and the RFB tunnel
(`ssh-transport`), supervised by `ssh-core`. Commands live on the session
window only.

### There are two ways into a terminal, and they are not the same one

1. **The sidecar**, documented in this section: a terminal opened *beside* a
   running VNC or RDP session from its toolbar, over its own SSH connection.
   Its own commands (`ssh_connect` and friends), its own `ssh://event`
   channel, its own session-id namespace. Use it for a shell next to a remote
   desktop.
2. **The protocol**, documented under [Sessions](#sessions-commandssessionrs):
   a host profile whose `protocol` is `"ssh"`, opened through the ordinary
   `connect_session` like any VNC or RDP session, appearing in the Library
   with its own tile and in the session registry with its own window or tab.
   Terminal bytes ride the **binary** channel (`msg_type = 3`, see
   `FRAME_FORMAT.md`), not `ssh://event`.

Both run on `ssh-core` and both verify host keys against the same pin store,
so trusting a machine once covers the terminal, the Files panel and the
tunnel alike. They differ only in lifecycle and transport, and a reader who
conflates them will look for terminal output on the wrong channel.

| Command | JS call | Returns |
|---|---|---|
| `ssh_probe` | `invoke("ssh_probe", { host, port?, timeoutMs? })` | `boolean`, never rejects; `port` defaults to 22 |
| `ssh_list_local_keys` | `invoke("ssh_list_local_keys")` | `LocalKeys`, **never rejects**; empty when there is no `~/.ssh` |
| `ssh_list_wsl_distros` | `invoke("ssh_list_wsl_distros", { config })` | `string[]`, **never rejects**; empty when the question cannot be answered |
| `ssh_connect` | `invoke("ssh_connect", { sessionId, windowLabel, config })` | `SshConnectOutcome` |
| `ssh_send` | `invoke("ssh_send", { sessionId, data })` | `void`; `data` is **base64** |
| `ssh_resize` | `invoke("ssh_resize", { sessionId, cols, rows })` | `void` |
| `ssh_reconnect_now` | `invoke("ssh_reconnect_now", { sessionId })` | `void` |
| `ssh_disconnect` | `invoke("ssh_disconnect", { sessionId })` | `void` |

`config` is `SshConnectRequest`: `{ host, port?, username?, auth?, keyPath?,
profileId?, cols?, rows?, multiplexer?, acceptHostKey? }`. An empty `username`
means "the same user as here". As everywhere else, **the webview picks an auth
kind, never a secret**: the password or passphrase is read from the keychain in
Rust and never travels back to JS.

### Why `data` is base64

PTY traffic is bytes, not text. A chunk routinely ends in the middle of a UTF-8
sequence, and control bytes are ordinary content, so neither survives a JSON
string. The framebuffer path solves the same problem with the binary framing in
`FRAME_FORMAT.md`, which earns its keep at megabytes per second; a terminal is
orders of magnitude quieter, so it rides the normal event channel instead.
Decode to a `Uint8Array` and hand it straight to the emulator.

### `ssh_list_local_keys`

Lists the private keys in the user's `~/.ssh`, so the host editor can offer a
list to pick from instead of a text box that wants an absolute path typed from
memory.

```jsonc
{
  "dir": "/Users/me/.ssh",          // where it looked; also where Browse opens
  "keys": [
    {
      "path": "/Users/me/.ssh/id_ed25519",
      "name": "id_ed25519",
      "kind": "ed25519",            // "" when it cannot be named unlocked
      "comment": "me@laptop",       // the .pub sibling's trailing comment
      "encrypted": false            // needs a passphrase to use
    }
  ]
}
```

**No key material crosses the boundary, and none needs to.** Each candidate is
read only far enough to tell a private key from a `known_hosts` (the first 4
KiB, which is all the identifying header), and `kind` and `comment` come from
the *public* half of the pair. The private key itself is read on the Rust side
at connect time, as always.

Like `ssh_list_wsl_distros` it **never rejects**: a machine that has never used
SSH has no `~/.ssh`, which is an ordinary state. `dir` still comes back so the
Browse button has somewhere to open, and the editor falls back to a path field.

### `ssh_list_wsl_distros`

`config` is the same `SshConnectRequest` shape `ssh_connect` takes. It
connects, runs `wsl.exe -l -q`, and returns the installed distribution names.

**It returns an empty array rather than rejecting** whenever the question
cannot be answered: the host has no WSL, no `wsl.exe`, no saved credential, or
a host key not yet trusted. Every one of those is an ordinary state, not a
failure, and this feeds a Detect button in a settings form: a rejection there
would raise an error dialog for something that is not wrong. The editor shows
a plain name field when the list comes back empty.

Note for anyone reimplementing the parse: `wsl.exe -l -q` writes **UTF-16LE**,
not UTF-8, even when every character in it is ASCII. Read as UTF-8 it becomes
a string with a NUL between each letter, which parses without error and then
matches nothing.

### `SshConnectOutcome`

```jsonc
{ "status": "ready", "endpoint": "me@box.local:22" }
{ "status": "host-key-prompt", "host": "…", "port": 22,
  "keyType": "ssh-ed25519", "fingerprint": "SHA256:…", "gateway": false }
{ "status": "host-key-changed", "host": "…", "port": 22,
  "expected": "SHA256:…", "actual": "SHA256:…", "gateway": false }
```

Same three-way shape and the same rules as `files_connect`, against the **same**
pin store, so trusting a machine once covers its terminal, its Files panel and
its tunnel alike. `host-key-prompt` is first contact: show the fingerprint and,
if the user accepts, call `ssh_connect` again with `acceptHostKey` set to it.
`host-key-changed` is a **HARD STOP** (PRD/08 §4, PRD/10 §4.3): there is
deliberately no way to accept it and the UI must offer none.

A saved VNC or RDP host whose tunnel is on and whose SSH server is another
machine is reached through that server, as `files_connect` does. Then the first
prompt may be for the gateway's key, with `gateway` true, and the next for the
machine's own.

### `ssh://event`

Per-session, emitted to the session's window. Flat payload, `sessionId`
alongside a kebab-case `type`, same conventions as `files://event`.

| `type` | Extra fields |
|---|---|
| `output` | `data` (base64 PTY bytes) |
| `reset` | `data` (base64); see below |
| `bell` | none |
| `notice` | `message`, a line for the UI's status area, never for the terminal |
| `state` | the `TerminalState` fields, flattened |

`reset` is **not** `output` and the distinction is load bearing. Those bytes are
the app's own correction after a link died: a remote `tmux` or `vim` switches
the terminal into mouse reporting (`CSI ? 1000 h`, `?1002h`, `?1006h`),
bracketed paste (`?2004h`) and the alternate screen (`?1049h`), and is expected
to switch them back on exit. A severed link never gives it the chance, so the
local emulator is left reporting every mouse movement as escape garbage at the
prompt. `ssh-core`'s `modes::ModeTracker` watches what the remote turned on and
emits exactly what undoes it. Write these bytes to the emulator like output, but
never log or replay them as something the server said.

### `TerminalState`

```jsonc
{ "sessionId": "…", "type": "state", "state": "connecting", "endpoint": "me@box:22" }
{ "sessionId": "…", "type": "state", "state": "connected", "endpoint": "me@box:22",
  "multiplexer": "tmux", "resumed": true }
{ "sessionId": "…", "type": "state", "state": "reconnecting", "attempt": 2,
  "delayMs": 500, "reason": "the connection stopped responding" }
{ "sessionId": "…", "type": "state", "state": "disconnected",
  "reason": "…", "canRetry": true, "symbol": "ssh-unresponsive" }
```

`multiplexer` is `null` for a plain login shell, either because that is what was
asked for or because the multiplexer was missing and the session fell back (a
`notice` says so when it does). `resumed` is true only when the attach found a
session that was **already running**, which is the case where the user's work
survived a drop; creating one reports `false`.

`symbol` is a stable identifier for the failure so the UI can match on the kind
of problem and supply its own sentence. Matching on `reason` instead makes every
copy edit a silent behaviour change. Known values: `ssh-timeout`,
`ssh-auth-failed`, `ssh-key-unreadable`, `ssh-agent-unavailable`,
`ssh-host-key-unknown`, `ssh-host-key-changed`, `ssh-host-key-rejected`,
`ssh-connect-failed`, `ssh-pty-refused`, `ssh-shell-refused`,
`ssh-shell-exited`, `ssh-detached`, `ssh-unresponsive`, `ssh-bad-config`.

`ssh-detached` is worth telling apart from `ssh-shell-exited`. Detaching from
a multiplexer makes the attach command exit cleanly, so at the protocol level
the two are the same event, but they mean opposite things: `exit` ended the
work, a detach deliberately left it running. A UI that sees `ssh-detached`
should say the session is still on the remote and offer to reattach, not
report a failure. The session deliberately does not reconnect itself here:
reattaching someone who just asked to detach would make detaching
impossible. Treat an unknown
`symbol` as no symbol and fall back to `reason`.

### Reconnect

The session reconnects itself on the shared `remote-core` backoff ladder
(250 ms doubling to a 15 s cap, ±20% jitter), so `reconnecting` events arrive
without the UI asking. `ssh_reconnect_now` skips the remaining delay **and**
resets the attempt counter, for a user who knows the network is back.

Keystrokes sent while disconnected are dropped, deliberately: replaying a buffer
of them into a shell that reappears minutes later is how half a command gets
run. A resize sent while disconnected **is** kept and applied to the next
connection.

---

## `.rdp` file import, `commands/rdpfile.rs`

| Command | JS call | Returns |
|---|---|---|
| `import_rdp_file` | `invoke("import_rdp_file", { path })` | `RdpImport` |
| `import_rdp_files` | `invoke("import_rdp_files", { paths })` | `RdpFileImport[]` |

**The webview sends a path, never file content.** The parser is pure and
takes bytes, so the shell does the reading: a `.rdp` file may carry a
`password 51:b:` line, which is a DPAPI blob rather than plaintext but is
still a secret, and keeping the bytes on the Rust side is one fewer place it
can be logged. It also means the one megabyte size cap is enforced from the
file's metadata, before the read, rather than after the webview has already
pulled a gigabyte off disk.

`RdpImport` is `{ profile, username?, mapped[], ignored[], unparseable,
warnings[], desktopSize? }`. `profile` is a whole draft `HostProfile` with
`protocol: "rdp"`, because `save_host` deserializes a whole one and a draft
missing a field would be rejected at save time, which is a confusing place to
find out. `mapped`, `ignored` and `warnings` are **key names and sentences
only**; no value from the file ever appears in them.

Nothing here writes. The draft goes to the host editor and the user saves it
through the ordinary `save_host`, so an import is reviewable before it
becomes a profile, and an imported profile's password is still only stored
after a server has accepted it.

`import_rdp_files` never fails as a whole: one refused file among ten must
not lose the other nine, so each row carries either an `import` or an
`error`, in the order the paths were given.

Errors, for a file that must not become a profile at all: unreadable, over
the size cap, or one that launches a RemoteApp, which does something
materially different from opening a desktop. Everything else is a warning on
an otherwise usable draft, because a file the user chose to import should not
be refused over one setting this app does not have.

---

## Mismatched builds

The shell and the webview ship together, so a mismatch is a development
accident (a stale `ui/dist` against a rebuilt shell, or a hot reloading vite
server) rather than something a user meets. It still has to not corrupt data.

### An old UI against a new shell

* `list_hosts` returns two extra keys. The old UI's interface lacks them,
  TypeScript does not check at runtime, and they are carried around
  untouched.
* `save_host` is the dangerous one and it is safe **because** of that
  carrying. `HostsContext.saveHost` builds the payload as
  `{ ...(existing ?? blankHostProfile()), ...host }` where `existing` came
  from `list_hosts`, so the two unknown keys survive the round trip. An RDP
  host edited by an old UI stays an RDP host.
* The failure mode that would exist without `#[serde(default)]` on the two
  new Rust fields is a *new* host, where `blankHostProfile()` supplies no
  `protocol` and `save_host` would reject the whole struct with "invalid
  args". The defaults make it succeed and produce a VNC host, which is the
  right answer.
* `provide_credentials` without `domain`, `connect_session` without
  `protocol`, `has_password` without `protocol` and `deep_probe` without
  `protocol` all deserialize to `None`, because Tauri allows an `Option<T>`
  argument to be absent. Each falls back to exactly what it did before.
* New `session://event` types hit the webview's `default: break`.
* `list_active_sessions` and the `sessions://` broadcasts carry an extra
  `protocol` key, which the old UI ignores.
* One case is worse than the rest and is worth naming. The `rdpSettings`
  blob is carried opaquely by `save_host`, so it survives that round trip,
  but an **editor** that parses it into a typed object and writes a fresh one
  does not: a UI build predating a field drops it. See the re-emit rule under
  [the blob](#the-rdpsettings-blob).

### A new UI against an old shell

It degrades to "RDP does not exist" rather than to anything broken.

* `save_host` sends two extra keys. `HostProfile` has no
  `deny_unknown_fields`, so serde ignores them and the profile saves as VNC,
  silently. Acceptable for a development mismatch, but worth knowing: the
  symptom is "I set it to RDP and it saved as VNC".
* `connect_session` with `protocol: "rdp"` fails with Tauri's "invalid args"
  for the unknown argument. Loud, which is right.
* `provide_credentials` with `domain` fails the same way, so the credential
  prompt does nothing on an old shell. Noted so nobody loses an afternoon.
* `import_rdp_file` does not exist, so the importer's entry point errors
  rather than half working.
* The new `PinScheme` includes `"rdp-tls"`, which an old shell's parser
  rejects. Unreachable in practice, since an old shell never raises an
  `rdp-tls` prompt.

The rule that follows: **the shell lands first.** Every shell side addition
goes in before any UI change that depends on it, and the UI change ships in
the same release.

### `library://agent-open` (shell to the library webview)

Emitted to the main window when an agent asks the plane to open a machine.
Payload `{ hostId?, address, port, protocol }`. The library webview answers by
running its own `openSession`, the same path a click takes, so the session
lands in a tab or a window according to the person's preference and is
de-duplicated against one already open. The shell then finds the session by
machine and reports it to the agent. If the main window is absent or does not
claim a session within five seconds, the shell opens a window instead.
