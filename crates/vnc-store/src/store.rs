use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension, Row};

use remote_core::ProtocolKind;

use crate::{
    now_ts, CertPin, CredentialKind, CredentialProfile, Error, Group, HistoryEntry, HostProfile,
    Result, Tag, VaultRef,
};

/// Refusals shared by [`Store::save_credential`] and
/// [`crate::save_credential_profile`], which the webview shows verbatim
/// (after the `invalid data: ` prefix).
pub(crate) const VAULT_NEEDS_ITEM: &str = "a credential kept in a password manager needs an item";
pub(crate) const VAULT_NOT_A_KEY: &str =
    "a credential kept in a password manager signs in with a password, not an SSH key";

/// Numbered migrations, applied in order. `PRAGMA user_version` records how
/// many have run; future schema changes append a new entry here.
const MIGRATIONS: &[&str] = &[
    // v1, initial schema (PRD 03 §5) + settings + cert_pins.
    r#"
    CREATE TABLE hosts (
      id            TEXT PRIMARY KEY,        -- uuid; also the keyring account key
      friendly_name TEXT NOT NULL,
      address       TEXT NOT NULL,           -- host or IP
      port          INTEGER NOT NULL DEFAULT 5900,
      group_id      TEXT REFERENCES groups(id),
      os_hint       TEXT,                    -- macos|windows|linux|qemu|unknown
      server_hint   TEXT,                    -- e.g. "TigerVNC 3.8", "macOS Screen Sharing"
      security_pref TEXT,                    -- auto|vencrypt-x509|ra2|apple-dh|vncauth|none
      quality_pref  TEXT DEFAULT 'auto',     -- auto|high|medium|low|bw
      color_depth   INTEGER,                 -- override; null = auto
      scaling_mode  TEXT DEFAULT 'fit',      -- fit|aspect-fit|actual|remote-resize
      keyboard_mode TEXT DEFAULT 'auto',     -- keysym|unicode|scancode
      passthrough   INTEGER DEFAULT 0,
      view_only     INTEGER DEFAULT 0,
      ssh_tunnel    TEXT,                    -- json: {enabled,host,user,port,auth,...}
      wol_mac       TEXT,
      wol_broadcast TEXT,
      network_id    TEXT,
      cert_pin      TEXT,                    -- sha256 SPKI for TOFU
      has_password  INTEGER DEFAULT 0,       -- secret lives in keychain, not here
      thumbnail_at  INTEGER,
      last_connected INTEGER,
      connect_count INTEGER DEFAULT 0,
      created_at    INTEGER, updated_at INTEGER
    );
    CREATE TABLE groups (id TEXT PRIMARY KEY, name TEXT, parent_id TEXT, sort INTEGER);
    CREATE TABLE tags   (id TEXT PRIMARY KEY, name TEXT, color TEXT);
    CREATE TABLE host_tags (host_id TEXT, tag_id TEXT, PRIMARY KEY(host_id, tag_id));
    CREATE TABLE history (id INTEGER PRIMARY KEY, host_id TEXT, connected_at INTEGER,
                          duration_s INTEGER, security_type TEXT, disconnect_reason TEXT);
    CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);
    CREATE TABLE cert_pins (host TEXT, port INTEGER, sha256_spki TEXT, subject TEXT,
                            first_trusted_at INTEGER, last_seen_at INTEGER,
                            security_type TEXT, PRIMARY KEY(host, port));
    CREATE INDEX idx_hosts_address ON hosts(address, port);
    CREATE INDEX idx_history_host ON history(host_id, connected_at);
    "#,
    // v2, one endpoint can authenticate with more than one kind of server
    // key, so a pin is keyed by which key it describes.
    //
    // TLS/VeNCrypt pins the X.509 SubjectPublicKeyInfo; RA2 pins the server's
    // raw RSA key. They are unrelated values for the same (host, port), so a
    // single-pin table made a server offering both look like an identity
    // change on whichever path it did not pin first.
    //
    // Every row that exists at this point was written by the TLS path (it was
    // the only writer), so it backfills as 'tls'. Dropping or mislabelling
    // them would silently re-prompt for hosts the user already trusted, which
    // is indistinguishable from the bug this migration fixes.
    r#"
    ALTER TABLE cert_pins RENAME TO cert_pins_v1;
    CREATE TABLE cert_pins (host TEXT NOT NULL, port INTEGER NOT NULL,
                            scheme TEXT NOT NULL DEFAULT 'tls',
                            sha256_spki TEXT, subject TEXT,
                            first_trusted_at INTEGER, last_seen_at INTEGER,
                            security_type TEXT, PRIMARY KEY(host, port, scheme));
    INSERT INTO cert_pins (host, port, scheme, sha256_spki, subject,
                           first_trusted_at, last_seen_at, security_type)
      SELECT host, port, 'tls', sha256_spki, subject,
             first_trusted_at, last_seen_at, security_type
      FROM cert_pins_v1;
    DROP TABLE cert_pins_v1;
    "#,
    // v3, a host profile names the protocol it speaks (PRDRDP/00 D8).
    //
    // Every row that exists at this point was created by a build that spoke
    // only RFB, so 'vnc' is the only value those rows could ever have meant,
    // which makes the backfill a statement of fact rather than a guess. Port
    // 5900 stays whatever it was; nothing about an existing profile changes
    // except that it now says out loud what it always was.
    //
    // rdp_settings holds the RDP-only options as JSON, the same way ssh_tunnel
    // holds the SSH gateway options. It is NULL for a VNC profile and must
    // stay NULL rather than becoming '{}', so "no RDP settings" and "RDP
    // settings that happen to be empty" cannot be confused.
    //
    // SQLite allows ADD COLUMN with NOT NULL only when a non-null default is
    // supplied, which is satisfied here, and allows it inside the transaction
    // `Store::migrate` opens for every migration. So unlike v2 this is three
    // statements and no table rebuild, which is why every existing row keeps
    // its rowid, its created_at and its pins untouched.
    //
    // No new index. The obvious candidate, hosts(protocol, address, port),
    // would be dead weight: the only address lookup normalizes the address
    // inside the query and therefore cannot use an index on `address` at all
    // (see `find_host_by_address`). If profile counts ever grow enough to
    // matter, the fix is a stored generated column holding the normalized
    // address, which repays both lookups at once, and it is a separate change
    // with its own migration.
    //
    // history.protocol has no writer yet and neither does the table, but the
    // column is added now: adding it later means a second migration for the
    // same feature, and a history row that does not say which protocol it
    // recorded is ambiguous the moment RDP ships. The alternative considered
    // was namespacing the security_type strings instead ("rdp/tls+credssp"),
    // rejected because it invites the UI to parse meaning out of a display
    // string.
    r#"
    ALTER TABLE hosts ADD COLUMN protocol TEXT NOT NULL DEFAULT 'vnc';
    ALTER TABLE hosts ADD COLUMN rdp_settings TEXT;
    ALTER TABLE history ADD COLUMN protocol TEXT NOT NULL DEFAULT 'vnc';
    "#,
    // SSH joins VNC and RDP as a protocol a profile can speak, and like RDP it
    // needs a settings blob of its own: which multiplexer to attach to, the
    // session name, a startup command, the terminal's appearance.
    //
    // Nullable with no default, exactly like `rdp_settings`, because NULL and
    // `"{}"` must stay different: "not an SSH profile" is not "an SSH profile
    // with nothing set". A `DEFAULT '{}'` would erase that on every existing
    // row.
    //
    // The `protocol` column itself needs nothing: it is free text and the
    // store deliberately never validates it, so `'ssh'` already stores and
    // reads back. That is the same property that keeps a row written by a
    // newer build listable and deletable rather than stranded.
    r#"
    ALTER TABLE hosts ADD COLUMN ssh_settings TEXT;
    "#,
    // Which session to take on a Mac with someone else at its screen. NULL
    // means ask, so every existing row keeps today's meaning without a
    // default. An older build's upsert does not name the column and so
    // leaves it as it is.
    r#"
    ALTER TABLE hosts ADD COLUMN mac_session TEXT;
    "#,
    // v6, saved credentials a host can point at instead of holding its own
    // (issue #98). One row per credential, with nothing secret in it: the
    // password or key passphrase lives in the keychain under
    // `credential:<id>`, exactly as a host's lives under its own id, and
    // `has_secret` is only a flag, like `hosts.has_password`.
    //
    // `hosts.credential_id` is nullable with no default, so every existing
    // row reads as "keeps its own credential", which is what it was. There is
    // no REFERENCES clause on purpose: a dangling id has to stay a readable,
    // editable host (it falls back to its own entry) rather than a row that
    // makes a later delete fail, and `Store::delete_credential` unlinks every
    // host in the same transaction anyway. A build older than this one never
    // writes the column in its upsert, so editing a host there keeps the link.
    r#"
    CREATE TABLE credentials (
      id         TEXT PRIMARY KEY,
      name       TEXT NOT NULL,
      kind       TEXT NOT NULL,          -- password | ssh-key
      username   TEXT,
      domain     TEXT,
      key_path   TEXT,
      has_secret INTEGER NOT NULL DEFAULT 0,
      created_at INTEGER, updated_at INTEGER
    );
    ALTER TABLE hosts ADD COLUMN credential_id TEXT;
    CREATE INDEX idx_hosts_credential ON hosts(credential_id);
    "#,
    // v7, a saved credential can keep its user name and password in a password
    // manager instead of in DeskVNC. The columns name the item: the provider id,
    // the item id, and the item's name as it was when picked (display only).
    // None of them is a secret. NULL for every existing row, which is exactly
    // what they are: credentials whose secret is in the keychain under
    // `credential:<id>`. A build older than this one never names these columns in
    // its upsert, so editing a credential there keeps the link; it reads such a
    // row as a password credential with no user and no secret, so its hosts ask.
    r#"
    ALTER TABLE credentials ADD COLUMN vault_provider  TEXT;
    ALTER TABLE credentials ADD COLUMN vault_item_id   TEXT;
    ALTER TABLE credentials ADD COLUMN vault_item_name TEXT;
    "#,
];

/// The canonical form of a host address, for deciding whether two spellings
/// mean the same machine.
///
/// Host names are case-insensitive and mDNS hands out fully-qualified names
/// with a trailing dot; neither should split one machine into two. This lives
/// here rather than in the shell because the same rule has to hold for the
/// stored `hosts.address` column (see [`Store::find_host_by_address`]) and for
/// the shell's live-session identity, and two copies of it would drift.
///
/// ASCII-only lowercasing, deliberately: it is what SQLite's `lower()` does,
/// so the Rust and SQL sides of the comparison stay identical.
pub fn normalize_address(address: &str) -> String {
    address.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// SQLite-backed persistence. `Send + Sync`: the connection is wrapped in a
/// `parking_lot::Mutex`, so the Tauri shell can hold one `Store` in managed
/// state and call it from multiple tasks.
pub struct Store {
    dir: PathBuf,
    conn: Mutex<Connection>,
}

impl Store {
    /// Opens (and migrates) the database.
    ///
    /// `data_dir` overrides the location (used by tests); `None` resolves the
    /// platform app-data directory via `directories`.
    pub fn open(data_dir: Option<PathBuf>) -> Result<Self> {
        let dir = match data_dir {
            Some(d) => d,
            None => directories::ProjectDirs::from("com", "deskvncviewer", "DeskVNCViewer")
                .ok_or(Error::NoDataDir)?
                .data_dir()
                .to_path_buf(),
        };
        std::fs::create_dir_all(&dir)?;
        std::fs::create_dir_all(dir.join("thumbnails"))?;

        let mut conn = Connection::open(dir.join("deskvnc.db"))?;
        conn.busy_timeout(Duration::from_millis(5000))?;
        // journal_mode returns a row; query it instead of pragma_update.
        let _mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        conn.pragma_update(None, "foreign_keys", "ON")?;

        Self::migrate(&mut conn)?;
        Ok(Self {
            dir,
            conn: Mutex::new(conn),
        })
    }

    fn migrate(conn: &mut Connection) -> Result<()> {
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let version = version.max(0) as usize;
        for (idx, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (idx + 1) as i64)?;
            tx.commit()?;
            tracing::info!(version = idx + 1, "applied schema migration");
        }
        Ok(())
    }

    /// The resolved data directory (DB, thumbnails, credential file live here).
    pub fn data_dir(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn conn_lock(&self) -> parking_lot::MutexGuard<'_, Connection> {
        self.conn.lock()
    }

    // ---- hosts ---------------------------------------------------------

    pub fn list_hosts(&self) -> Result<Vec<HostProfile>> {
        let conn = self.conn.lock();
        let mut stmt =
            conn.prepare("SELECT * FROM hosts ORDER BY friendly_name COLLATE NOCASE, address")?;
        let mut hosts = stmt
            .query_map([], host_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        // Join tag ids in one pass.
        let mut tag_map: HashMap<String, Vec<String>> = HashMap::new();
        let mut stmt = conn.prepare("SELECT host_id, tag_id FROM host_tags ORDER BY tag_id")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (host_id, tag_id) = row?;
            tag_map.entry(host_id).or_default().push(tag_id);
        }
        for host in &mut hosts {
            if let Some(tags) = tag_map.remove(&host.id) {
                host.tags = tags;
            }
        }
        Ok(hosts)
    }

    pub fn get_host(&self, id: &str) -> Result<Option<HostProfile>> {
        let conn = self.conn.lock();
        let host = conn
            .query_row("SELECT * FROM hosts WHERE id = ?1", [id], host_from_row)
            .optional()?;
        match host {
            Some(mut h) => {
                h.tags = host_tag_ids(&conn, id)?;
                Ok(Some(h))
            }
            None => Ok(None),
        }
    }

    /// Upserts the profile (including its tag assignments). `created_at` is
    /// preserved on update; `updated_at` is set to now.
    pub fn save_host(&self, profile: &HostProfile) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let now = now_ts();
        tx.execute(
            "INSERT INTO hosts (
                id, friendly_name, address, port, group_id, os_hint, server_hint,
                security_pref, quality_pref, color_depth, scaling_mode, keyboard_mode,
                passthrough, view_only, ssh_tunnel, wol_mac, wol_broadcast, network_id,
                cert_pin, has_password, thumbnail_at, last_connected, connect_count,
                created_at, updated_at, protocol, rdp_settings, ssh_settings, mac_session,
                credential_id
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,
                       ?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30)
             ON CONFLICT(id) DO UPDATE SET
                friendly_name=excluded.friendly_name, address=excluded.address,
                port=excluded.port, group_id=excluded.group_id, os_hint=excluded.os_hint,
                server_hint=excluded.server_hint, security_pref=excluded.security_pref,
                quality_pref=excluded.quality_pref, color_depth=excluded.color_depth,
                scaling_mode=excluded.scaling_mode, keyboard_mode=excluded.keyboard_mode,
                passthrough=excluded.passthrough, view_only=excluded.view_only,
                ssh_tunnel=excluded.ssh_tunnel, wol_mac=excluded.wol_mac,
                wol_broadcast=excluded.wol_broadcast, network_id=excluded.network_id,
                cert_pin=excluded.cert_pin, has_password=excluded.has_password,
                thumbnail_at=excluded.thumbnail_at,
                last_connected=CASE
                    WHEN hosts.last_connected IS NULL THEN excluded.last_connected
                    WHEN excluded.last_connected IS NULL THEN hosts.last_connected
                    ELSE MAX(hosts.last_connected, excluded.last_connected)
                END,
                connect_count=MAX(COALESCE(hosts.connect_count, 0), COALESCE(excluded.connect_count, 0)),
                updated_at=excluded.updated_at,
                protocol=excluded.protocol, rdp_settings=excluded.rdp_settings,
                ssh_settings=excluded.ssh_settings, mac_session=excluded.mac_session,
                credential_id=excluded.credential_id",
            params![
                profile.id,
                profile.friendly_name,
                profile.address,
                profile.port,
                profile.group_id,
                profile.os_hint,
                profile.server_hint,
                profile.security_pref,
                profile.quality_pref,
                profile.color_depth,
                profile.scaling_mode,
                profile.keyboard_mode,
                profile.passthrough as i64,
                profile.view_only as i64,
                profile.ssh_tunnel,
                profile.wol_mac,
                profile.wol_broadcast,
                profile.network_id,
                profile.cert_pin,
                profile.has_password as i64,
                profile.thumbnail_at,
                profile.last_connected,
                profile.connect_count,
                if profile.created_at > 0 {
                    profile.created_at
                } else {
                    now
                },
                now,
                profile.protocol,
                profile.rdp_settings,
                profile.ssh_settings,
                profile.mac_session,
                profile.credential_id.as_deref().filter(|id| !id.is_empty()),
            ],
        )?;
        tx.execute("DELETE FROM host_tags WHERE host_id = ?1", [&profile.id])?;
        for tag_id in &profile.tags {
            tx.execute(
                "INSERT OR IGNORE INTO host_tags (host_id, tag_id) VALUES (?1, ?2)",
                params![profile.id, tag_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes the profile, its tag assignments and history rows, its
    /// thumbnail file, and (best-effort) its keychain secret.
    /// Delete a saved host, and the server keys trusted for its address and
    /// port when no other saved host uses that endpoint.
    ///
    /// Pins are keyed by endpoint rather than by host, so a quick connect can
    /// carry one. That used to mean deleting a host left its pins behind, and
    /// a host added again at the same address (an `.rdp` imported a second
    /// time, say) met the old pin and reported a changed identity on its very
    /// first connection, with nothing in the library to explain where the
    /// old key came from (issue #111). Somebody deleting the entry expects
    /// the next connection to start from scratch, so it does: the next
    /// connection is a first use, with the usual prompt. Another saved host
    /// at the same address and port still relies on the pins, so they stay.
    pub fn delete_host(&self, id: &str) -> Result<()> {
        {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            let endpoint: Option<(String, i64)> = tx
                .query_row("SELECT address, port FROM hosts WHERE id = ?1", [id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            tx.execute("DELETE FROM host_tags WHERE host_id = ?1", [id])?;
            tx.execute("DELETE FROM history WHERE host_id = ?1", [id])?;
            tx.execute("DELETE FROM hosts WHERE id = ?1", [id])?;
            if let Some((address, port)) = endpoint {
                let wanted = normalize_address(&address);
                let shared = {
                    let mut stmt = tx.prepare("SELECT address FROM hosts WHERE port = ?1")?;
                    let others = stmt
                        .query_map([port], |r| r.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    others.iter().any(|a| normalize_address(a) == wanted)
                };
                if !shared {
                    delete_endpoint_pins(&tx, &address, port)?;
                }
            }
            tx.commit()?;
        }
        self.delete_thumbnail(id)?;
        // Best-effort keychain cleanup. The encrypted-file fallback (if in
        // use) is cleaned by CredentialStore::delete, which the app layer
        // calls alongside this.
        if let Ok(entry) = keyring::Entry::new(crate::KEYRING_SERVICE, id) {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(e) => tracing::debug!(host_id = id, error = %e, "keychain cleanup failed"),
            }
        }
        Ok(())
    }

    /// The saved host for an endpoint, matched on the *normalized* address
    /// (see [`normalize_address`]).
    ///
    /// An exact string compare would treat `Studio.local`, `studio.local` and
    /// the fully-qualified `studio.local.` mDNS hands out as three different
    /// machines, which is precisely how quick connect would end up minting a
    /// duplicate host record for a machine the user already has. The session
    /// layer already calls those one machine, so this has to agree.
    ///
    /// Normalizing inside the query costs the `idx_hosts_address` index, which
    /// is a fair trade: a personal library is tens of rows, and a duplicate
    /// tile is visible to the user in a way a table scan never will be. The
    /// oldest match wins so repeat lookups are stable.
    ///
    /// The protocol is part of the match and is never inferred from the port.
    /// Two profiles for one address and port under different protocols are
    /// allowed to exist, and this is what makes them addressable separately:
    /// one TCP port carries one service, so in practice only one of them ever
    /// works, and refusing to store the pair would mean a user who mistyped a
    /// port once cannot fix it by adding the right profile. The library is a
    /// list of what the user asked for, not a model of the network
    /// (PRDRDP/08 §2.6).
    pub fn find_host_by_address(
        &self,
        protocol: ProtocolKind,
        address: &str,
        port: u16,
    ) -> Result<Option<HostProfile>> {
        let id: Option<String> = {
            let conn = self.conn.lock();
            conn.query_row(
                "SELECT id FROM hosts
                  WHERE lower(rtrim(trim(address), '.')) = ?1 AND port = ?2
                    AND protocol = ?3
                  ORDER BY created_at, id LIMIT 1",
                params![normalize_address(address), port, protocol.as_str()],
                |r| r.get(0),
            )
            .optional()?
        };
        match id {
            Some(id) => self.get_host(&id),
            None => Ok(None),
        }
    }

    /// The host profile for a bare endpoint, creating one if there is none.
    ///
    /// Quick connect has no profile, and credentials are keyed by host id, so
    /// "remember this password" on an ad-hoc session has nowhere to put the
    /// secret. Adopting the endpoint as a host is what makes that tick mean
    /// what it says. Callers must only reach here when the user actually asked
    /// to save something: a plain quick connect stays ad-hoc and leaves no
    /// trace in the library.
    ///
    /// The address doubles as the name, it is the only thing known about the
    /// machine at this point, and the user can rename it afterwards.
    ///
    /// The protocol comes from the caller and is never inferred. Without it
    /// this is a real bug rather than a theoretical one: the profile is built
    /// from [`HostProfile::default`], whose protocol is `"vnc"`, so quick
    /// connecting `rdp://10.0.0.5` and saving the password would mint a VNC
    /// profile pointing at port 3389, which fails on every later connect from
    /// the tile (PRDRDP/08 §2.6).
    pub fn adopt_endpoint_for(
        &self,
        protocol: ProtocolKind,
        address: &str,
        port: u16,
    ) -> Result<HostProfile> {
        let profile = HostProfile {
            friendly_name: address.trim().to_string(),
            address: address.trim().to_string(),
            port,
            protocol: protocol.as_str().to_string(),
            ..Default::default()
        };
        self.ensure_auto_host(&profile, false).map(|(host, _)| host)
    }

    /// Atomically find or create an automatically saved endpoint. Manual
    /// saves still allow multiple profiles for the same endpoint.
    pub fn ensure_auto_host(
        &self,
        profile: &HostProfile,
        enrich: bool,
    ) -> Result<(HostProfile, bool)> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM hosts WHERE lower(rtrim(trim(address), '.')) = ?1
             AND port = ?2 AND protocol = ?3 ORDER BY created_at, id LIMIT 1",
                params![
                    normalize_address(&profile.address),
                    profile.port,
                    profile.protocol
                ],
                |row| row.get(0),
            )
            .optional()?;

        let (id, changed) = if let Some(id) = existing {
            let current: HostProfile =
                tx.query_row("SELECT * FROM hosts WHERE id = ?1", [&id], host_from_row)?;
            let should_rename = enrich
                && current.friendly_name.trim() == current.address.trim()
                && !profile.friendly_name.trim().is_empty()
                && profile.friendly_name != current.friendly_name;
            if should_rename {
                tx.execute(
                    "UPDATE hosts SET friendly_name = ?1,
                     os_hint = CASE WHEN os_hint IS NULL OR os_hint = 'unknown' THEN ?2 ELSE os_hint END,
                     server_hint = COALESCE(server_hint, ?3), wol_mac = COALESCE(wol_mac, ?4),
                     updated_at = ?5 WHERE id = ?6",
                    params![profile.friendly_name, profile.os_hint, profile.server_hint, profile.wol_mac, now_ts(), id],
                )?;
            }
            (id, should_rename)
        } else {
            let now = now_ts();
            let id = if profile.id.is_empty() {
                uuid::Uuid::new_v4().to_string()
            } else {
                profile.id.clone()
            };
            tx.execute(
                "INSERT INTO hosts (id, friendly_name, address, port, protocol, os_hint, server_hint, wol_mac, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
                params![id, profile.friendly_name, profile.address.trim(), profile.port, profile.protocol,
                    profile.os_hint, profile.server_hint, profile.wol_mac, now],
            )?;
            (id, true)
        };

        let mut host: HostProfile =
            tx.query_row("SELECT * FROM hosts WHERE id = ?1", [&id], host_from_row)?;
        host.tags = host_tag_ids(&tx, &id)?;
        tx.commit()?;
        Ok((host, changed))
    }

    /// [`Store::adopt_endpoint_for`] under [`ProtocolKind::Vnc`].
    ///
    /// The two argument spelling `src-tauri/src/commands/session.rs:247` still
    /// calls. It stays until the shell lane passes the session's protocol,
    /// because a VNC-only build could not have meant anything else, and it is
    /// deleted in the same commit that changes that call site.
    pub fn adopt_endpoint(&self, address: &str, port: u16) -> Result<HostProfile> {
        self.adopt_endpoint_for(ProtocolKind::Vnc, address, port)
    }

    /// Records a successful connection: bumps `last_connected` and
    /// `connect_count`.
    pub fn touch_connected(&self, id: &str) -> Result<()> {
        let now = now_ts();
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE hosts SET last_connected = ?1, connect_count = connect_count + 1,
                              updated_at = ?1
             WHERE id = ?2",
            params![now, id],
        )?;
        if changed == 0 {
            return Err(Error::InvalidData("host no longer exists".into()));
        }
        Ok(())
    }

    /// Mark a typed credential as saved without overwriting concurrent host edits.
    pub fn mark_typed_credential_saved(
        &self,
        id: &str,
        unlink_credential: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE hosts SET has_password = 1,
             credential_id = CASE WHEN credential_id = ?1 THEN NULL ELSE credential_id END,
             updated_at = ?2 WHERE id = ?3",
            params![unlink_credential, now_ts(), id],
        )?;
        Ok(())
    }

    // ---- saved credentials ----------------------------------------------

    /// Every saved credential, by name. Nothing secret: the password or
    /// passphrase is in the keychain, `has_secret` only says one is there.
    pub fn list_credentials(&self) -> Result<Vec<CredentialProfile>> {
        let conn = self.conn.lock();
        let mut stmt =
            conn.prepare("SELECT * FROM credentials ORDER BY name COLLATE NOCASE, id")?;
        let rows = stmt
            .query_map([], credential_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_credential(&self, id: &str) -> Result<Option<CredentialProfile>> {
        let conn = self.conn.lock();
        Ok(conn
            .query_row(
                "SELECT * FROM credentials WHERE id = ?1",
                [id],
                credential_from_row,
            )
            .optional()?)
    }

    /// Upserts a saved credential. `created_at` is kept on update.
    ///
    /// A credential kept in a password manager (`vault` set) must be a
    /// password credential naming an item, and is written with no user name,
    /// domain, key path or secret flag of its own whatever the caller sent:
    /// all of that comes from the vault at connect.
    pub fn save_credential(&self, c: &CredentialProfile) -> Result<()> {
        if c.name.trim().is_empty() {
            return Err(Error::InvalidData("a saved credential needs a name".into()));
        }
        if c.credential_kind().is_none() {
            return Err(Error::InvalidData(format!(
                "unknown credential kind: {}",
                c.kind
            )));
        }
        let vault = c.vault.as_ref();
        if let Some(v) = vault {
            if v.provider.trim().is_empty() || v.item_id.trim().is_empty() {
                return Err(Error::InvalidData(VAULT_NEEDS_ITEM.into()));
            }
            if c.credential_kind() != Some(CredentialKind::Password) {
                return Err(Error::InvalidData(VAULT_NOT_A_KEY.into()));
            }
        }
        let in_vault = vault.is_some();
        let now = now_ts();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO credentials (id, name, kind, username, domain, key_path, has_secret,
                                      created_at, updated_at,
                                      vault_provider, vault_item_id, vault_item_name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, kind=excluded.kind, username=excluded.username,
                domain=excluded.domain, key_path=excluded.key_path,
                has_secret=excluded.has_secret, updated_at=excluded.updated_at,
                vault_provider=excluded.vault_provider,
                vault_item_id=excluded.vault_item_id,
                vault_item_name=excluded.vault_item_name",
            params![
                c.id,
                c.name.trim(),
                c.kind,
                if in_vault {
                    None
                } else {
                    c.username.as_deref()
                },
                if in_vault { None } else { c.domain.as_deref() },
                if in_vault {
                    None
                } else {
                    c.key_path.as_deref()
                },
                (c.has_secret && !in_vault) as i64,
                if c.created_at > 0 { c.created_at } else { now },
                now,
                vault.map(|v| v.provider.trim()),
                vault.map(|v| v.item_id.trim()),
                vault
                    .and_then(|v| v.item_name.as_deref())
                    .map(str::trim)
                    .filter(|n| !n.is_empty()),
            ],
        )?;
        Ok(())
    }

    /// The hosts that sign in with this credential, as `(id, friendly name)`
    /// by name, so a delete can say which machines it affects.
    pub fn hosts_using_credential(&self, id: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, friendly_name FROM hosts WHERE credential_id = ?1
             ORDER BY friendly_name COLLATE NOCASE, id",
        )?;
        let rows = stmt
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Deletes a saved credential and unlinks every host that used it, in one
    /// transaction, returning the ids of those hosts. The keychain secret is
    /// the caller's to remove (see [`crate::delete_credential_profile`]).
    pub fn delete_credential(&self, id: &str) -> Result<Vec<String>> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let unlinked = {
            let mut stmt =
                tx.prepare("SELECT id FROM hosts WHERE credential_id = ?1 ORDER BY id")?;
            let rows = stmt
                .query_map([id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let now = now_ts();
        tx.execute(
            "UPDATE hosts SET credential_id = NULL, updated_at = ?1 WHERE credential_id = ?2",
            params![now, id],
        )?;
        tx.execute("DELETE FROM credentials WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(unlinked)
    }

    // ---- groups / tags -------------------------------------------------

    pub fn list_groups(&self) -> Result<Vec<Group>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, parent_id, sort FROM groups ORDER BY sort, name COLLATE NOCASE",
        )?;
        let groups = stmt
            .query_map([], |r| {
                Ok(Group {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    parent_id: r.get(2)?,
                    sort: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(groups)
    }

    pub fn save_group(&self, g: &Group) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO groups (id, name, parent_id, sort) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                name=excluded.name, parent_id=excluded.parent_id, sort=excluded.sort",
            params![g.id, g.name, g.parent_id, g.sort],
        )?;
        Ok(())
    }

    /// Deletes a group. Hosts in it become ungrouped; child groups are
    /// re-rooted (their `parent_id` is cleared).
    pub fn delete_group(&self, id: &str) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute("UPDATE hosts SET group_id = NULL WHERE group_id = ?1", [id])?;
        tx.execute(
            "UPDATE groups SET parent_id = NULL WHERE parent_id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM groups WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Removes the group `from` and moves what it held somewhere else, in one
    /// transaction. Returns how many hosts moved.
    ///
    /// This is both halves of issue #115: renaming a group onto the name of
    /// another one merges the two (`into` is that other group), and deleting a
    /// group that still holds hosts moves them first (`into` is the group the
    /// user picked, or `None` for no group). Hosts are never deleted here.
    ///
    /// Subgroups of `from` move under `into`. With no `into`, or when `into`
    /// sits inside the subgroup being moved (which would make a loop), they
    /// move up one level instead, to the parent `from` had.
    pub fn merge_group(&self, from: &str, into: Option<&str>) -> Result<usize> {
        if into == Some(from) {
            return Err(Error::InvalidData(
                "a group cannot be merged into itself".into(),
            ));
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let parents: std::collections::HashMap<String, Option<String>> = {
            let mut stmt = tx.prepare("SELECT id, parent_id FROM groups")?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter().collect()
        };
        let Some(from_parent) = parents.get(from).cloned() else {
            return Err(Error::InvalidData(format!("no such group: {from}")));
        };
        if let Some(target) = into {
            if !parents.contains_key(target) {
                return Err(Error::InvalidData(format!("no such group: {target}")));
            }
        }
        // True when `id` is `ancestor` or sits somewhere below it. The walk is
        // capped so a loop already in an old file cannot hang the app.
        let within = |id: &str, ancestor: &str| -> bool {
            let mut cur = Some(id.to_string());
            for _ in 0..=parents.len() {
                match cur {
                    Some(ref c) if c == ancestor => return true,
                    Some(ref c) => cur = parents.get(c).cloned().flatten(),
                    None => return false,
                }
            }
            false
        };

        let moved = tx.execute(
            "UPDATE hosts SET group_id = ?1, updated_at = ?2 WHERE group_id = ?3",
            params![into, now_ts(), from],
        )?;
        let children: Vec<String> = parents
            .iter()
            .filter(|(_, p)| p.as_deref() == Some(from))
            .map(|(id, _)| id.clone())
            .collect();
        for child in children {
            let new_parent = match into {
                Some(target) if !within(target, &child) => Some(target.to_string()),
                _ => from_parent.clone(),
            };
            tx.execute(
                "UPDATE groups SET parent_id = ?1 WHERE id = ?2",
                params![new_parent, child],
            )?;
        }
        tx.execute("DELETE FROM groups WHERE id = ?1", [from])?;
        tx.commit()?;
        Ok(moved)
    }

    /// Removes the tag `from` and puts `into` on every host that carried it,
    /// in one transaction. Returns how many hosts carried `from`.
    ///
    /// Renaming a tag onto the name of another tag lands here. A host that
    /// already had both ends up with `into` once.
    pub fn merge_tag(&self, from: &str, into: &str) -> Result<usize> {
        if from == into {
            return Err(Error::InvalidData(
                "a tag cannot be merged into itself".into(),
            ));
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        for id in [from, into] {
            let known: i64 =
                tx.query_row("SELECT count(*) FROM tags WHERE id = ?1", [id], |r| {
                    r.get(0)
                })?;
            if known == 0 {
                return Err(Error::InvalidData(format!("no such tag: {id}")));
            }
        }
        let hosts: Vec<String> = {
            let mut stmt = tx.prepare("SELECT host_id FROM host_tags WHERE tag_id = ?1")?;
            let rows = stmt
                .query_map([from], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let now = now_ts();
        for host_id in &hosts {
            tx.execute(
                "INSERT OR IGNORE INTO host_tags (host_id, tag_id) VALUES (?1, ?2)",
                params![host_id, into],
            )?;
            tx.execute(
                "UPDATE hosts SET updated_at = ?1 WHERE id = ?2",
                params![now, host_id],
            )?;
        }
        tx.execute("DELETE FROM host_tags WHERE tag_id = ?1", [from])?;
        tx.execute("DELETE FROM tags WHERE id = ?1", [from])?;
        tx.commit()?;
        Ok(hosts.len())
    }

    pub fn list_tags(&self) -> Result<Vec<Tag>> {
        let conn = self.conn.lock();
        let mut stmt =
            conn.prepare("SELECT id, name, color FROM tags ORDER BY name COLLATE NOCASE")?;
        let tags = stmt
            .query_map([], |r| {
                Ok(Tag {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    color: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(tags)
    }

    pub fn save_tag(&self, t: &Tag) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO tags (id, name, color) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, color=excluded.color",
            params![t.id, t.name, t.color],
        )?;
        Ok(())
    }

    pub fn delete_tag(&self, id: &str) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM host_tags WHERE tag_id = ?1", [id])?;
        tx.execute("DELETE FROM tags WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Replaces the host's tag set.
    pub fn set_host_tags(&self, host_id: &str, tag_ids: &[String]) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM host_tags WHERE host_id = ?1", [host_id])?;
        for tag_id in tag_ids {
            tx.execute(
                "INSERT OR IGNORE INTO host_tags (host_id, tag_id) VALUES (?1, ?2)",
                params![host_id, tag_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Moves every host in `host_ids` into `group_id` in one transaction, or
    /// out of every group when `group_id` is `None`.
    ///
    /// A drag onto a group tile drops a whole selection at once, and a
    /// failure partway through must not leave half the selection moved, so
    /// this runs as one transaction rather than one `save_host` per host.
    ///
    /// `hosts.group_id` references `groups(id)` with foreign keys on, so a
    /// `group_id` that does not exist fails the update and rolls back,
    /// instead of silently leaving hosts pointed at nothing.
    pub fn set_hosts_group(&self, host_ids: &[String], group_id: Option<&str>) -> Result<()> {
        if host_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let now = now_ts();
        for host_id in host_ids {
            tx.execute(
                "UPDATE hosts SET group_id = ?1, updated_at = ?2 WHERE id = ?3",
                params![group_id, now, host_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Adds one tag to every host in `host_ids`, in one transaction.
    ///
    /// This is per-tag, not a whole-set replace like [`Store::set_host_tags`].
    /// A multi-select drag drops one tag onto hosts that likely already carry
    /// different tags of their own, and replacing each host's whole set would
    /// clobber whatever the other hosts in the selection already had.
    /// Re-adding a tag a host already has is a no-op, not an error.
    pub fn add_tag_to_hosts(&self, host_ids: &[String], tag_id: &str) -> Result<()> {
        if host_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        // `host_tags` predates foreign keys and has none, so nothing in the
        // schema stops a row naming a tag that no longer exists. That row is
        // invisible in the interface (the tag it names cannot be looked up)
        // yet it silently filters the host out of a tag search, so refuse it
        // here rather than write it.
        let known: i64 =
            tx.query_row("SELECT count(*) FROM tags WHERE id = ?1", [tag_id], |r| {
                r.get(0)
            })?;
        if known == 0 {
            return Err(crate::Error::InvalidData(format!("no such tag: {tag_id}")));
        }
        let now = now_ts();
        for host_id in host_ids {
            tx.execute(
                "INSERT OR IGNORE INTO host_tags (host_id, tag_id) VALUES (?1, ?2)",
                params![host_id, tag_id],
            )?;
            tx.execute(
                "UPDATE hosts SET updated_at = ?1 WHERE id = ?2",
                params![now, host_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Removes one tag from every host in `host_ids`, in one transaction.
    ///
    /// See [`Store::add_tag_to_hosts`] for why this is per-tag rather than a
    /// whole-set replace: it must leave every other tag on each host alone.
    pub fn remove_tag_from_hosts(&self, host_ids: &[String], tag_id: &str) -> Result<()> {
        if host_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let now = now_ts();
        for host_id in host_ids {
            tx.execute(
                "DELETE FROM host_tags WHERE host_id = ?1 AND tag_id = ?2",
                params![host_id, tag_id],
            )?;
            tx.execute(
                "UPDATE hosts SET updated_at = ?1 WHERE id = ?2",
                params![now, host_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---- history -------------------------------------------------------

    /// Inserts a history record; the entry's `id` is ignored and the newly
    /// assigned row id is returned.
    pub fn add_history(&self, e: &HistoryEntry) -> Result<i64> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO history (host_id, connected_at, duration_s, security_type,
                                  disconnect_reason, protocol)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                e.host_id,
                e.connected_at,
                e.duration_s,
                e.security_type,
                e.disconnect_reason,
                e.protocol
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Most recent first; optionally filtered to one host.
    pub fn list_history(&self, host_id: Option<&str>, limit: u32) -> Result<Vec<HistoryEntry>> {
        let conn = self.conn.lock();
        let map = |r: &Row<'_>| -> rusqlite::Result<HistoryEntry> {
            Ok(HistoryEntry {
                id: r.get(0)?,
                host_id: r.get(1)?,
                connected_at: r.get(2)?,
                duration_s: r.get(3)?,
                security_type: r.get(4)?,
                disconnect_reason: r.get(5)?,
                // Defensive `Option` on a NOT NULL column, matching
                // `host_from_row`: it keeps the mapper total if a future
                // migration ever rebuilds the table.
                protocol: r
                    .get::<_, Option<String>>(6)?
                    .unwrap_or_else(|| ProtocolKind::Vnc.as_str().to_string()),
            })
        };
        let entries = match host_id {
            Some(hid) => {
                let mut stmt = conn.prepare(
                    "SELECT id, host_id, connected_at, duration_s, security_type,
                            disconnect_reason, protocol
                     FROM history WHERE host_id = ?1
                     ORDER BY connected_at DESC, id DESC LIMIT ?2",
                )?;
                let entries = stmt
                    .query_map(params![hid, limit], map)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                entries
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id, host_id, connected_at, duration_s, security_type,
                            disconnect_reason, protocol
                     FROM history ORDER BY connected_at DESC, id DESC LIMIT ?1",
                )?;
                let entries = stmt
                    .query_map(params![limit], map)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                entries
            }
        };
        Ok(entries)
    }

    // ---- settings (simple KV) ------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock();
        Ok(conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ---- certificate pins (TOFU) ---------------------------------------

    /// The pin for one endpoint *and one key scheme* (`"tls"`, `"ra2"`).
    ///
    /// The scheme is part of the key: a TLS certificate and an RA2 RSA key for
    /// the same `(host, port)` are unrelated values, and matching one against
    /// the other would raise a false "identity changed" alarm. An unrecognised
    /// scheme string simply matches nothing.
    pub fn get_cert_pin(&self, host: &str, port: u16, scheme: &str) -> Result<Option<CertPin>> {
        let conn = self.conn.lock();
        Ok(conn
            .query_row(
                "SELECT host, port, scheme, sha256_spki, subject, first_trusted_at,
                        last_seen_at, security_type
                 FROM cert_pins WHERE host = ?1 AND port = ?2 AND scheme = ?3",
                params![host, port, scheme],
                cert_pin_from_row,
            )
            .optional()?)
    }

    /// Every pin stored for an endpoint, whatever the scheme.
    ///
    /// Connecting reads all of them: which security type will be negotiated is
    /// not known until the handshake, so every pin that could apply has to be
    /// in hand before it starts.
    pub fn list_cert_pins(&self, host: &str, port: u16) -> Result<Vec<CertPin>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT host, port, scheme, sha256_spki, subject, first_trusted_at,
                    last_seen_at, security_type
             FROM cert_pins WHERE host = ?1 AND port = ?2 ORDER BY scheme",
        )?;
        let pins = stmt
            .query_map(params![host, port], cert_pin_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(pins)
    }

    pub fn save_cert_pin(&self, pin: &CertPin) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO cert_pins (host, port, scheme, sha256_spki, subject,
                                    first_trusted_at, last_seen_at, security_type)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(host, port, scheme) DO UPDATE SET
                sha256_spki=excluded.sha256_spki, subject=excluded.subject,
                first_trusted_at=excluded.first_trusted_at,
                last_seen_at=excluded.last_seen_at, security_type=excluded.security_type",
            params![
                pin.host,
                pin.port,
                pin.scheme,
                pin.sha256_spki,
                pin.subject,
                pin.first_trusted_at,
                pin.last_seen_at,
                pin.security_type,
            ],
        )?;
        Ok(())
    }

    pub fn delete_cert_pin(&self, host: &str, port: u16, scheme: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM cert_pins WHERE host = ?1 AND port = ?2 AND scheme = ?3",
            params![host, port, scheme],
        )?;
        Ok(())
    }

    /// Forget every pin for an endpoint, whatever the scheme.
    ///
    /// This is what "stop trusting this machine" means: the user is not
    /// distinguishing a TLS certificate from an RA2 key, and leaving one
    /// behind would keep the endpoint half-trusted.
    ///
    /// The address is matched the way saved hosts are
    /// ([`normalize_address`]), because the pin was stored under whatever
    /// spelling was dialled and the library may hold another.
    pub fn delete_cert_pins(&self, host: &str, port: u16) -> Result<usize> {
        let conn = self.conn.lock();
        delete_endpoint_pins(&conn, host, i64::from(port))
    }

    /// Flushes the WAL into the main database file (used by tests that
    /// inspect the raw DB bytes).
    #[cfg(test)]
    pub(crate) fn checkpoint(&self) -> Result<()> {
        let conn = self.conn.lock();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }
}

/// Delete every pin stored for `host` (any spelling that normalises to the
/// same address) and `port`. Returns how many rows went.
fn delete_endpoint_pins(conn: &Connection, host: &str, port: i64) -> Result<usize> {
    let wanted = normalize_address(host);
    let spellings = {
        let mut stmt = conn.prepare("SELECT DISTINCT host FROM cert_pins WHERE port = ?1")?;
        let hosts = stmt
            .query_map([port], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        hosts
    };
    let mut removed = 0;
    for spelling in spellings.iter().filter(|h| normalize_address(h) == wanted) {
        removed += conn.execute(
            "DELETE FROM cert_pins WHERE host = ?1 AND port = ?2",
            params![spelling, port],
        )?;
    }
    Ok(removed)
}

fn host_tag_ids(conn: &Connection, host_id: &str) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT tag_id FROM host_tags WHERE host_id = ?1 ORDER BY tag_id")?;
    let tags = stmt
        .query_map([host_id], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(tags)
}

/// Column order: host, port, scheme, sha256_spki, subject, first_trusted_at,
/// last_seen_at, security_type.
fn cert_pin_from_row(row: &Row<'_>) -> rusqlite::Result<CertPin> {
    Ok(CertPin {
        host: row.get(0)?,
        port: row.get::<_, i64>(1)? as u16,
        // A row written by a future version with a scheme this build does not
        // know is readable, not fatal, it just never matches a lookup.
        scheme: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
        sha256_spki: row.get(3)?,
        subject: row.get(4)?,
        first_trusted_at: row.get(5)?,
        last_seen_at: row.get(6)?,
        security_type: row.get(7)?,
    })
}

fn host_from_row(row: &Row<'_>) -> rusqlite::Result<HostProfile> {
    Ok(HostProfile {
        id: row.get("id")?,
        friendly_name: row.get("friendly_name")?,
        address: row.get("address")?,
        port: row.get::<_, i64>("port")? as u16,
        group_id: row.get("group_id")?,
        os_hint: row.get("os_hint")?,
        server_hint: row.get("server_hint")?,
        security_pref: row.get("security_pref")?,
        quality_pref: row
            .get::<_, Option<String>>("quality_pref")?
            .unwrap_or_else(|| "auto".to_string()),
        color_depth: row.get("color_depth")?,
        scaling_mode: row
            .get::<_, Option<String>>("scaling_mode")?
            .unwrap_or_else(|| "fit".to_string()),
        keyboard_mode: row
            .get::<_, Option<String>>("keyboard_mode")?
            .unwrap_or_else(|| "auto".to_string()),
        passthrough: row.get::<_, Option<i64>>("passthrough")?.unwrap_or(0) != 0,
        view_only: row.get::<_, Option<i64>>("view_only")?.unwrap_or(0) != 0,
        ssh_tunnel: row.get("ssh_tunnel")?,
        wol_mac: row.get("wol_mac")?,
        wol_broadcast: row.get("wol_broadcast")?,
        network_id: row.get("network_id")?,
        cert_pin: row.get("cert_pin")?,
        has_password: row.get::<_, Option<i64>>("has_password")?.unwrap_or(0) != 0,
        thumbnail_at: row.get("thumbnail_at")?,
        last_connected: row.get("last_connected")?,
        connect_count: row.get::<_, Option<i64>>("connect_count")?.unwrap_or(0),
        tags: Vec::new(),
        created_at: row.get::<_, Option<i64>>("created_at")?.unwrap_or(0),
        updated_at: row.get::<_, Option<i64>>("updated_at")?.unwrap_or(0),
        // The `Option` plus `unwrap_or_else` is not dead code even though the
        // column is NOT NULL. It matches the defensive style of every other
        // text column above and keeps the mapper total if a future migration
        // ever rebuilds the table. An unrecognised value is preserved
        // verbatim, never mapped onto a protocol we do know.
        protocol: row
            .get::<_, Option<String>>("protocol")?
            .unwrap_or_else(|| ProtocolKind::Vnc.as_str().to_string()),
        rdp_settings: row.get("rdp_settings")?,
        ssh_settings: row.get("ssh_settings")?,
        mac_session: row.get("mac_session")?,
        credential_id: row.get("credential_id")?,
    })
}

fn credential_from_row(row: &Row<'_>) -> rusqlite::Result<CredentialProfile> {
    let kind: String = row.get("kind")?;
    // Only a password credential can be kept in a vault. An older build edits
    // these rows without knowing the vault columns, so it can turn one into an
    // SSH key and leave them filled in. Such a row signs in with its key
    // (`linked_vault_item`), and reading it as a key and nothing else keeps
    // the webview from labelling it as a vault credential, or turning it back
    // into one on the next save.
    let vault = match crate::CredentialKind::parse(&kind) {
        Some(crate::CredentialKind::Password) => vault_from_row(row)?,
        _ => None,
    };
    Ok(CredentialProfile {
        id: row.get("id")?,
        name: row.get("name")?,
        kind,
        username: row.get("username")?,
        domain: row.get("domain")?,
        key_path: row.get("key_path")?,
        has_secret: row.get::<_, Option<i64>>("has_secret")?.unwrap_or(0) != 0,
        vault,
        created_at: row.get::<_, Option<i64>>("created_at")?.unwrap_or(0),
        updated_at: row.get::<_, Option<i64>>("updated_at")?.unwrap_or(0),
    })
}

/// The password manager item a credential row names, only when both the
/// provider and the item id are there. A half-written row (one of them blank)
/// reads as a DeskVNC credential, which has no secret, so its hosts ask.
fn vault_from_row(row: &Row<'_>) -> rusqlite::Result<Option<VaultRef>> {
    let text = |col: &str| -> rusqlite::Result<Option<String>> {
        Ok(row
            .get::<_, Option<String>>(col)?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()))
    };
    let (Some(provider), Some(item_id)) = (text("vault_provider")?, text("vault_item_id")?) else {
        return Ok(None);
    };
    Ok(Some(VaultRef {
        provider,
        item_id,
        item_name: text("vault_item_name")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HostProfile;

    fn temp_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
        (dir, store)
    }

    #[test]
    fn concurrent_auto_save_and_credential_adoption_share_one_host() {
        use std::sync::{Arc, Barrier};

        let dir = tempfile::tempdir().unwrap();
        let auto = Store::open(Some(dir.path().to_path_buf())).unwrap();
        let credential = Store::open(Some(dir.path().to_path_buf())).unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let other = barrier.clone();
        let first = std::thread::spawn(move || {
            let proposed = HostProfile {
                address: "BOX.example.".into(),
                friendly_name: "Studio".into(),
                os_hint: Some("linux".into()),
                ..Default::default()
            };
            other.wait();
            auto.ensure_auto_host(&proposed, true).unwrap().0
        });
        let second = std::thread::spawn(move || {
            barrier.wait();
            credential
                .adopt_endpoint_for(ProtocolKind::Vnc, "box.example", 5900)
                .unwrap()
        });

        let one = first.join().unwrap();
        let two = second.join().unwrap();
        assert_eq!(one.id, two.id);
        let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
        let hosts = store.list_hosts().unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].friendly_name, "Studio");
        assert_eq!(hosts[0].os_hint.as_deref(), Some("linux"));

        let manual = HostProfile {
            address: "box.example".into(),
            ..Default::default()
        };
        store.save_host(&manual).unwrap();
        assert_eq!(store.list_hosts().unwrap().len(), 2);
    }

    #[test]
    fn auto_save_and_credential_adoption_agree_in_both_orders() {
        for credential_first in [true, false] {
            let (_dir, store) = temp_store();
            let proposed = HostProfile {
                address: "box.example".into(),
                friendly_name: "Studio".into(),
                ..Default::default()
            };
            let adopt = || {
                store
                    .adopt_endpoint_for(ProtocolKind::Vnc, "box.example", 5900)
                    .unwrap()
            };
            let ensure = || store.ensure_auto_host(&proposed, true).unwrap().0;
            let (one, two) = if credential_first {
                (adopt(), ensure())
            } else {
                (ensure(), adopt())
            };

            assert_eq!(one.id, two.id);
            let hosts = store.list_hosts().unwrap();
            assert_eq!(hosts.len(), 1);
            assert_eq!(hosts[0].friendly_name, "Studio");
        }
    }

    #[test]
    fn auto_save_keeps_an_existing_custom_name_and_credential_flag() {
        let (_dir, store) = temp_store();
        let host = HostProfile {
            address: "box.example".into(),
            friendly_name: "Kitchen".into(),
            has_password: true,
            ..Default::default()
        };
        store.save_host(&host).unwrap();
        let proposal = HostProfile {
            friendly_name: "GNOME".into(),
            ..host.clone()
        };
        let (saved, changed) = store.ensure_auto_host(&proposal, true).unwrap();

        assert!(!changed);
        assert_eq!(saved.id, host.id);
        assert_eq!(saved.friendly_name, "Kitchen");
        assert!(saved.has_password);
    }

    #[test]
    fn typed_credential_mark_preserves_newer_host_edits() {
        let (_dir, store) = temp_store();
        let mut host = sample_host("Before", "10.0.0.5");
        store.save_host(&host).unwrap();
        host.friendly_name = "After".into();
        store.save_host(&host).unwrap();
        store.mark_typed_credential_saved(&host.id, None).unwrap();

        let saved = store.get_host(&host.id).unwrap().unwrap();
        assert_eq!(saved.friendly_name, "After");
        assert!(saved.has_password);

        host.credential_id = Some("new-link".into());
        store.save_host(&host).unwrap();
        store
            .mark_typed_credential_saved(&host.id, Some("old-link"))
            .unwrap();
        assert_eq!(
            store
                .get_host(&host.id)
                .unwrap()
                .unwrap()
                .credential_id
                .as_deref(),
            Some("new-link")
        );
        store
            .mark_typed_credential_saved(&host.id, Some("new-link"))
            .unwrap();
        assert_eq!(
            store.get_host(&host.id).unwrap().unwrap().credential_id,
            None
        );
    }

    fn sample_host(name: &str, address: &str) -> HostProfile {
        HostProfile {
            friendly_name: name.to_string(),
            address: address.to_string(),
            port: 5901,
            os_hint: Some("macos".into()),
            server_hint: Some("macOS Screen Sharing".into()),
            security_pref: Some("apple-dh".into()),
            quality_pref: "high".into(),
            color_depth: Some(24),
            scaling_mode: "aspect-fit".into(),
            keyboard_mode: "unicode".into(),
            passthrough: true,
            view_only: false,
            ssh_tunnel: Some(r#"{"enabled":true,"host":"jump","port":22}"#.into()),
            wol_mac: Some("aa:bb:cc:dd:ee:ff".into()),
            wol_broadcast: Some("192.168.1.255".into()),
            network_id: Some("home-wifi".into()),
            cert_pin: Some("ab".repeat(32)),
            has_password: true,
            mac_session: Some("share".into()),
            ..Default::default()
        }
    }

    #[test]
    fn schema_creation_and_migration_idempotency() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
            let conn = store.conn.lock();
            let v: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v as usize, MIGRATIONS.len());
            for table in [
                "hosts",
                "groups",
                "tags",
                "host_tags",
                "history",
                "settings",
                "cert_pins",
                "credentials",
            ] {
                let n: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                        [table],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(n, 1, "missing table {table}");
            }
            // Migration v3's columns, checked by name rather than by
            // `MIGRATIONS.len()` alone: a migration that ran and did nothing
            // would still bump the pragma.
            for (table, column) in [
                ("hosts", "protocol"),
                ("hosts", "rdp_settings"),
                ("hosts", "ssh_settings"),
                ("hosts", "mac_session"),
                ("hosts", "credential_id"),
                ("credentials", "vault_provider"),
                ("credentials", "vault_item_id"),
                ("credentials", "vault_item_name"),
                ("history", "protocol"),
            ] {
                let found: i64 = conn
                    .query_row(
                        &format!(
                            "SELECT count(*) FROM pragma_table_info('{table}') WHERE name = ?1"
                        ),
                        [column],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(found, 1, "missing column {table}.{column}");
            }
        }
        // Re-opening must not fail or re-run migrations.
        let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
        let v: i64 = store
            .conn
            .lock()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
    }

    #[test]
    fn host_crud_round_trip() {
        let (_dir, store) = temp_store();
        let host = sample_host("Living Room Mac", "192.168.1.42");
        store.save_host(&host).unwrap();

        let got = store
            .get_host(&host.id)
            .unwrap()
            .expect("host should exist");
        assert_eq!(got.friendly_name, "Living Room Mac");
        assert_eq!(got.address, "192.168.1.42");
        assert_eq!(got.port, 5901);
        assert_eq!(got.os_hint.as_deref(), Some("macos"));
        assert_eq!(got.quality_pref, "high");
        assert_eq!(got.scaling_mode, "aspect-fit");
        assert_eq!(got.keyboard_mode, "unicode");
        assert!(got.passthrough);
        assert!(!got.view_only);
        assert!(got.has_password);
        assert_eq!(got.ssh_tunnel, host.ssh_tunnel);
        assert_eq!(got.cert_pin, host.cert_pin);
        assert_eq!(got.mac_session.as_deref(), Some("share"));
        assert_eq!(got.created_at, host.created_at);

        // Update (upsert on same id) preserves created_at.
        let mut renamed = got.clone();
        renamed.friendly_name = "Bedroom Mac".into();
        store.save_host(&renamed).unwrap();
        let got2 = store.get_host(&host.id).unwrap().unwrap();
        assert_eq!(got2.friendly_name, "Bedroom Mac");
        assert_eq!(got2.created_at, host.created_at);
        assert_eq!(store.list_hosts().unwrap().len(), 1);

        // find_host_by_address
        let found = store
            .find_host_by_address(ProtocolKind::Vnc, "192.168.1.42", 5901)
            .unwrap()
            .unwrap();
        assert_eq!(found.id, host.id);
        assert!(store
            .find_host_by_address(ProtocolKind::Vnc, "192.168.1.42", 5900)
            .unwrap()
            .is_none());
        assert!(
            store
                .find_host_by_address(ProtocolKind::Rdp, "192.168.1.42", 5901)
                .unwrap()
                .is_none(),
            "a VNC profile must never answer an RDP lookup"
        );

        // touch_connected
        store.touch_connected(&host.id).unwrap();
        store.touch_connected(&host.id).unwrap();
        let touched = store.get_host(&host.id).unwrap().unwrap();
        assert_eq!(touched.connect_count, 2);
        // An editor may save an older snapshot after the connection was recorded.
        store.save_host(&renamed).unwrap();
        let after_stale_save = store.get_host(&host.id).unwrap().unwrap();
        assert_eq!(after_stale_save.connect_count, 2);
        assert_eq!(after_stale_save.last_connected, touched.last_connected);
        assert!(touched.last_connected.is_some());

        // Delete
        store.delete_host(&host.id).unwrap();
        assert!(store.get_host(&host.id).unwrap().is_none());
        assert!(store.list_hosts().unwrap().is_empty());
    }

    /// Ticking "remember this password" on a quick connect has to produce a
    /// host to key the credential by, or the tick is a lie (credentials live
    /// under a host id, never under a bare endpoint).
    #[test]
    fn a_quick_connect_that_saves_its_password_gains_a_host_record() {
        let (_dir, store) = temp_store();
        assert!(store.list_hosts().unwrap().is_empty());

        let adopted = store.adopt_endpoint("10.0.0.5", 5900).unwrap();
        assert_eq!(adopted.address, "10.0.0.5");
        assert_eq!(adopted.port, 5900);
        assert_eq!(
            adopted.friendly_name, "10.0.0.5",
            "the address is the only name known at this point"
        );
        assert!(uuid::Uuid::parse_str(&adopted.id).is_ok());
        assert!(!adopted.has_password, "the credential write sets that flag");

        let hosts = store.list_hosts().unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].id, adopted.id);
    }

    /// Quick connecting to the same machine twice must reuse its host, not
    /// pile up a tile per connect.
    #[test]
    fn a_second_quick_connect_to_the_same_endpoint_reuses_its_host_record() {
        let (_dir, store) = temp_store();
        let first = store.adopt_endpoint("10.0.0.5", 5900).unwrap();
        let second = store.adopt_endpoint("10.0.0.5", 5900).unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(store.list_hosts().unwrap().len(), 1);

        // A host the user saved by hand is adopted too, rather than shadowed
        // by a second record for the same endpoint.
        let mut named = store.get_host(&first.id).unwrap().unwrap();
        named.friendly_name = "Studio".into();
        store.save_host(&named).unwrap();
        let again = store.adopt_endpoint("10.0.0.5", 5900).unwrap();
        assert_eq!(again.id, first.id);
        assert_eq!(
            again.friendly_name, "Studio",
            "adopting an existing host must not rename it back to its address"
        );
    }

    /// The session layer already treats these spellings as one machine; the
    /// library has to agree or a re-connect mints a duplicate tile.
    #[test]
    fn case_and_the_mdns_trailing_dot_do_not_split_one_endpoint_in_two() {
        let (_dir, store) = temp_store();
        let adopted = store.adopt_endpoint("Studio.local", 5900).unwrap();

        for spelling in [
            "studio.local",
            "STUDIO.LOCAL",
            "studio.local.",
            " studio.local ",
        ] {
            assert_eq!(
                store.adopt_endpoint(spelling, 5900).unwrap().id,
                adopted.id,
                "{spelling} is the same machine"
            );
        }
        assert_eq!(store.list_hosts().unwrap().len(), 1);

        // …and it works the other way round: a host stored fully-qualified is
        // found by the short spelling the user types.
        let fq = store.adopt_endpoint("pi.local.", 5901).unwrap();
        assert_eq!(fq.address, "pi.local.", "the stored address is left as-is");
        assert_eq!(
            store
                .find_host_by_address(ProtocolKind::Vnc, "PI.local", 5901)
                .unwrap()
                .unwrap()
                .id,
            fq.id
        );
    }

    /// One address, two servers: a second display on the same box is its own
    /// machine as far as the library is concerned.
    #[test]
    fn the_same_address_on_another_port_is_another_host() {
        let (_dir, store) = temp_store();
        let a = store.adopt_endpoint("10.0.0.5", 5900).unwrap();
        let b = store.adopt_endpoint("10.0.0.5", 5901).unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!(store.list_hosts().unwrap().len(), 2);
    }

    #[test]
    fn groups_round_trip() {
        let (_dir, store) = temp_store();
        let g = Group {
            id: "g1".into(),
            name: "Home".into(),
            parent_id: None,
            sort: 0,
        };
        let child = Group {
            id: "g2".into(),
            name: "Office".into(),
            parent_id: Some("g1".into()),
            sort: 1,
        };
        store.save_group(&g).unwrap();
        store.save_group(&child).unwrap();
        assert_eq!(store.list_groups().unwrap().len(), 2);

        let mut host = sample_host("Grouped", "10.0.0.1");
        host.group_id = Some("g1".into());
        store.save_host(&host).unwrap();

        store.delete_group("g1").unwrap();
        let groups = store.list_groups().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].parent_id, None, "child group re-rooted");
        let h = store.get_host(&host.id).unwrap().unwrap();
        assert_eq!(h.group_id, None, "host ungrouped when its group is deleted");
    }

    fn group(id: &str, name: &str, parent: Option<&str>) -> Group {
        Group {
            id: id.into(),
            name: name.into(),
            parent_id: parent.map(Into::into),
            sort: 0,
        }
    }

    fn tag(id: &str, name: &str) -> Tag {
        Tag {
            id: id.into(),
            name: name.into(),
            color: "#4f8ef7".into(),
        }
    }

    /// Renaming is a plain save: the id stays, so hosts keep their group.
    #[test]
    fn renaming_a_group_or_tag_keeps_its_hosts() {
        let (_dir, store) = temp_store();
        store.save_group(&group("g1", "Office", None)).unwrap();
        store.save_tag(&tag("t1", "prod")).unwrap();
        let mut host = sample_host("A", "10.0.0.1");
        host.group_id = Some("g1".into());
        host.tags = vec!["t1".into()];
        store.save_host(&host).unwrap();

        store.save_group(&group("g1", "Head office", None)).unwrap();
        store.save_tag(&tag("t1", "production")).unwrap();

        assert_eq!(store.list_groups().unwrap()[0].name, "Head office");
        assert_eq!(store.list_tags().unwrap()[0].name, "production");
        let got = store.get_host(&host.id).unwrap().unwrap();
        assert_eq!(got.group_id.as_deref(), Some("g1"));
        assert_eq!(got.tags, vec!["t1".to_string()]);
    }

    #[test]
    fn merging_a_group_moves_its_hosts_and_never_deletes_them() {
        let (_dir, store) = temp_store();
        store.save_group(&group("a", "Lab", None)).unwrap();
        store.save_group(&group("b", "Office", None)).unwrap();
        store.save_group(&group("a1", "Rack", Some("a"))).unwrap();
        let mut x = sample_host("X", "10.0.0.1");
        x.group_id = Some("a".into());
        let mut y = sample_host("Y", "10.0.0.2");
        y.group_id = Some("b".into());
        let mut z = sample_host("Z", "10.0.0.3");
        z.group_id = Some("a1".into());
        for h in [&x, &y, &z] {
            store.save_host(h).unwrap();
        }

        assert_eq!(store.merge_group("a", Some("b")).unwrap(), 1);

        assert_eq!(store.list_hosts().unwrap().len(), 3, "no host is deleted");
        assert_eq!(
            store.get_host(&x.id).unwrap().unwrap().group_id.as_deref(),
            Some("b")
        );
        assert_eq!(
            store.get_host(&y.id).unwrap().unwrap().group_id.as_deref(),
            Some("b")
        );
        assert_eq!(
            store.get_host(&z.id).unwrap().unwrap().group_id.as_deref(),
            Some("a1"),
            "hosts in a subgroup stay in it"
        );
        let groups = store.list_groups().unwrap();
        assert!(groups.iter().all(|g| g.id != "a"));
        let rack = groups.iter().find(|g| g.id == "a1").unwrap();
        assert_eq!(
            rack.parent_id.as_deref(),
            Some("b"),
            "the subgroup moves under the target"
        );
    }

    #[test]
    fn deleting_a_group_to_no_group_ungroups_its_hosts_and_lifts_subgroups_one_level() {
        let (_dir, store) = temp_store();
        store.save_group(&group("top", "Sites", None)).unwrap();
        store
            .save_group(&group("mid", "East", Some("top")))
            .unwrap();
        store
            .save_group(&group("low", "Rack", Some("mid")))
            .unwrap();
        let mut x = sample_host("X", "10.0.0.1");
        x.group_id = Some("mid".into());
        store.save_host(&x).unwrap();

        assert_eq!(store.merge_group("mid", None).unwrap(), 1);

        assert_eq!(store.get_host(&x.id).unwrap().unwrap().group_id, None);
        let low = store
            .list_groups()
            .unwrap()
            .into_iter()
            .find(|g| g.id == "low")
            .unwrap();
        assert_eq!(low.parent_id.as_deref(), Some("top"));
    }

    #[test]
    fn merging_a_group_into_its_own_subgroup_makes_no_loop() {
        let (_dir, store) = temp_store();
        store.save_group(&group("a", "Lab", None)).unwrap();
        store.save_group(&group("a1", "Rack", Some("a"))).unwrap();
        store.save_group(&group("a2", "Shelf", Some("a1"))).unwrap();

        store.merge_group("a", Some("a2")).unwrap();

        let groups = store.list_groups().unwrap();
        let a1 = groups.iter().find(|g| g.id == "a1").unwrap();
        let a2 = groups.iter().find(|g| g.id == "a2").unwrap();
        assert_eq!(
            a1.parent_id, None,
            "a1 holds the target, so it moves up instead"
        );
        assert_eq!(a2.parent_id.as_deref(), Some("a1"));
    }

    #[test]
    fn merging_a_group_refuses_itself_and_unknown_groups_and_changes_nothing() {
        let (_dir, store) = temp_store();
        store.save_group(&group("a", "Lab", None)).unwrap();
        let mut x = sample_host("X", "10.0.0.1");
        x.group_id = Some("a".into());
        store.save_host(&x).unwrap();

        assert!(store.merge_group("a", Some("a")).is_err());
        assert!(store.merge_group("a", Some("missing")).is_err());
        assert!(store.merge_group("missing", None).is_err());
        assert_eq!(store.list_groups().unwrap().len(), 1);
        assert_eq!(
            store.get_host(&x.id).unwrap().unwrap().group_id.as_deref(),
            Some("a")
        );
    }

    #[test]
    fn merging_a_tag_moves_it_onto_every_host_once() {
        let (_dir, store) = temp_store();
        store.save_tag(&tag("old", "Prod")).unwrap();
        store.save_tag(&tag("new", "prod")).unwrap();
        store.save_tag(&tag("other", "lab")).unwrap();
        let mut a = sample_host("A", "10.0.0.1");
        a.tags = vec!["old".into(), "other".into()];
        let mut b = sample_host("B", "10.0.0.2");
        b.tags = vec!["old".into(), "new".into()];
        let mut c = sample_host("C", "10.0.0.3");
        c.tags = vec!["other".into()];
        for h in [&a, &b, &c] {
            store.save_host(h).unwrap();
        }

        assert_eq!(store.merge_tag("old", "new").unwrap(), 2);

        assert_eq!(
            store.get_host(&a.id).unwrap().unwrap().tags,
            vec!["new".to_string(), "other".to_string()]
        );
        assert_eq!(
            store.get_host(&b.id).unwrap().unwrap().tags,
            vec!["new".to_string()]
        );
        assert_eq!(
            store.get_host(&c.id).unwrap().unwrap().tags,
            vec!["other".to_string()]
        );
        assert!(store.list_tags().unwrap().iter().all(|t| t.id != "old"));
        assert!(store.merge_tag("new", "new").is_err());
        assert!(store.merge_tag("new", "gone").is_err());
        assert_eq!(store.list_tags().unwrap().len(), 2);
    }

    #[test]
    fn deleting_a_used_tag_keeps_the_hosts() {
        let (_dir, store) = temp_store();
        store.save_tag(&tag("t1", "prod")).unwrap();
        let mut a = sample_host("A", "10.0.0.1");
        a.tags = vec!["t1".into()];
        store.save_host(&a).unwrap();
        store.delete_tag("t1").unwrap();
        let got = store.get_host(&a.id).unwrap().unwrap();
        assert!(got.tags.is_empty());
        assert_eq!(store.list_hosts().unwrap().len(), 1);
    }

    #[test]
    fn tag_assignment() {
        let (_dir, store) = temp_store();
        let t1 = Tag {
            id: "t1".into(),
            name: "prod".into(),
            color: "#ff0000".into(),
        };
        let t2 = Tag {
            id: "t2".into(),
            name: "lab".into(),
            color: "#00ff00".into(),
        };
        store.save_tag(&t1).unwrap();
        store.save_tag(&t2).unwrap();
        assert_eq!(store.list_tags().unwrap().len(), 2);

        let host = sample_host("Tagged", "10.0.0.2");
        store.save_host(&host).unwrap();
        store
            .set_host_tags(&host.id, &["t1".into(), "t2".into()])
            .unwrap();
        let got = store.get_host(&host.id).unwrap().unwrap();
        assert_eq!(got.tags, vec!["t1".to_string(), "t2".to_string()]);
        assert_eq!(store.list_hosts().unwrap()[0].tags.len(), 2);

        // Replacing the set works.
        store.set_host_tags(&host.id, &["t2".into()]).unwrap();
        assert_eq!(
            store.get_host(&host.id).unwrap().unwrap().tags,
            vec!["t2".to_string()]
        );

        // Deleting a tag removes assignments.
        store.delete_tag("t2").unwrap();
        assert!(store.get_host(&host.id).unwrap().unwrap().tags.is_empty());

        // save_host also syncs tags carried on the profile.
        store.save_tag(&t1).unwrap();
        let mut host2 = store.get_host(&host.id).unwrap().unwrap();
        host2.tags = vec!["t1".into()];
        store.save_host(&host2).unwrap();
        assert_eq!(
            store.get_host(&host.id).unwrap().unwrap().tags,
            vec!["t1".to_string()]
        );
    }

    #[test]
    fn set_hosts_group_moves_a_selection_in_and_out_of_a_group() {
        let (_dir, store) = temp_store();
        store
            .save_group(&Group {
                id: "g1".into(),
                name: "Home".into(),
                parent_id: None,
                sort: 0,
            })
            .unwrap();
        let a = sample_host("A", "10.0.0.10");
        let b = sample_host("B", "10.0.0.11");
        store.save_host(&a).unwrap();
        store.save_host(&b).unwrap();
        let ids = vec![a.id.clone(), b.id.clone()];

        store.set_hosts_group(&ids, Some("g1")).unwrap();
        assert_eq!(
            store.get_host(&a.id).unwrap().unwrap().group_id,
            Some("g1".to_string())
        );
        assert_eq!(
            store.get_host(&b.id).unwrap().unwrap().group_id,
            Some("g1".to_string())
        );
        for host in store.list_hosts().unwrap() {
            assert_eq!(host.group_id, Some("g1".to_string()));
        }

        // Moving back out (None) clears the group on every id in the selection.
        store.set_hosts_group(&ids, None).unwrap();
        assert_eq!(store.get_host(&a.id).unwrap().unwrap().group_id, None);
        assert_eq!(store.get_host(&b.id).unwrap().unwrap().group_id, None);
    }

    #[test]
    fn set_hosts_group_into_an_unknown_group_errors_and_touches_nothing() {
        let (_dir, store) = temp_store();
        let a = sample_host("A", "10.0.0.12");
        store.save_host(&a).unwrap();
        let before = store.get_host(&a.id).unwrap().unwrap();

        assert!(
            store
                .set_hosts_group(std::slice::from_ref(&a.id), Some("does-not-exist"))
                .is_err(),
            "a nonexistent group id must surface as an error"
        );
        let after = store.get_host(&a.id).unwrap().unwrap();
        assert_eq!(after.group_id, before.group_id);
    }

    #[test]
    fn add_and_remove_tag_from_hosts_leaves_other_tags_alone() {
        let (_dir, store) = temp_store();
        for t in ["prod", "lab", "shared"] {
            store
                .save_tag(&Tag {
                    id: t.into(),
                    name: t.into(),
                    color: "#000000".into(),
                })
                .unwrap();
        }
        let a = sample_host("A", "10.0.0.20");
        let b = sample_host("B", "10.0.0.21");
        store.save_host(&a).unwrap();
        store.save_host(&b).unwrap();
        // A already carries a tag the bulk add must not clobber.
        store.set_host_tags(&a.id, &["prod".into()]).unwrap();
        let ids = vec![a.id.clone(), b.id.clone()];

        store.add_tag_to_hosts(&ids, "shared").unwrap();
        let got_a = store.get_host(&a.id).unwrap().unwrap();
        let got_b = store.get_host(&b.id).unwrap().unwrap();
        assert_eq!(got_a.tags, vec!["prod".to_string(), "shared".to_string()]);
        assert_eq!(got_b.tags, vec!["shared".to_string()]);

        // Adding a tag a host already has is a no-op, not an error or a duplicate.
        store.add_tag_to_hosts(&ids, "shared").unwrap();
        assert_eq!(
            store.get_host(&a.id).unwrap().unwrap().tags,
            vec!["prod".to_string(), "shared".to_string()]
        );

        // Removing it drops only that tag.
        store.remove_tag_from_hosts(&ids, "shared").unwrap();
        assert_eq!(
            store.get_host(&a.id).unwrap().unwrap().tags,
            vec!["prod".to_string()]
        );
        assert!(store.get_host(&b.id).unwrap().unwrap().tags.is_empty());
    }

    #[test]
    fn bulk_group_and_tag_ops_on_an_empty_selection_are_a_no_op() {
        let (_dir, store) = temp_store();
        store.set_hosts_group(&[], Some("whatever")).unwrap();
        store.add_tag_to_hosts(&[], "whatever").unwrap();
        store.remove_tag_from_hosts(&[], "whatever").unwrap();
        assert!(store.list_hosts().unwrap().is_empty());
    }

    /// `host_tags` has no foreign keys, so this check is the only thing
    /// standing between a deleted tag and a row nothing can ever show.
    #[test]
    fn add_tag_to_hosts_refuses_a_tag_that_does_not_exist() {
        let (_dir, store) = temp_store();
        let a = sample_host("A", "10.0.0.30");
        store.save_host(&a).unwrap();

        assert!(
            store
                .add_tag_to_hosts(std::slice::from_ref(&a.id), "deleted-in-another-window")
                .is_err(),
            "an unknown tag id must not be written as an orphan row"
        );
        assert!(store.get_host(&a.id).unwrap().unwrap().tags.is_empty());
    }

    #[test]
    fn history_round_trip() {
        let (_dir, store) = temp_store();
        let host = sample_host("Hist", "10.0.0.3");
        store.save_host(&host).unwrap();
        for i in 0..5 {
            let id = store
                .add_history(&HistoryEntry {
                    id: 0,
                    host_id: host.id.clone(),
                    connected_at: 1000 + i,
                    duration_s: Some(60 * i),
                    security_type: Some("VeNCrypt/X509Plain".into()),
                    disconnect_reason: if i == 4 { Some("user".into()) } else { None },
                    protocol: "vnc".into(),
                })
                .unwrap();
            assert!(id > 0);
        }
        store
            .add_history(&HistoryEntry {
                id: 0,
                host_id: "other-host".into(),
                connected_at: 2000,
                duration_s: None,
                // The RDP vocabulary for this column, PRDRDP/00 R12: the
                // authentication method, not a display string.
                security_type: Some("nla-ntlm".into()),
                disconnect_reason: None,
                protocol: "rdp".into(),
            })
            .unwrap();

        let all = store.list_history(None, 100).unwrap();
        assert_eq!(all.len(), 6);
        assert_eq!(all[0].connected_at, 2000, "most recent first");

        assert_eq!(all[0].protocol, "rdp");
        assert_eq!(all[0].security_type.as_deref(), Some("nla-ntlm"));

        let for_host = store.list_history(Some(&host.id), 3).unwrap();
        assert_eq!(for_host.len(), 3);
        assert_eq!(for_host[0].connected_at, 1004);
        assert!(for_host.iter().all(|e| e.host_id == host.id));
        assert!(for_host.iter().all(|e| e.protocol == "vnc"));
    }

    #[test]
    fn settings_kv() {
        let (_dir, store) = temp_store();
        assert!(store.get_setting("theme").unwrap().is_none());
        store.set_setting("theme", "dark").unwrap();
        assert_eq!(store.get_setting("theme").unwrap().as_deref(), Some("dark"));
        store.set_setting("theme", "light").unwrap();
        assert_eq!(
            store.get_setting("theme").unwrap().as_deref(),
            Some("light")
        );
    }

    fn sample_pin(host: &str, port: u16, scheme: &str, spki: &str) -> CertPin {
        CertPin {
            host: host.into(),
            port,
            scheme: scheme.into(),
            sha256_spki: spki.into(),
            subject: format!("CN={host}"),
            first_trusted_at: 111,
            last_seen_at: 111,
            security_type: None,
        }
    }

    #[test]
    fn cert_pin_round_trip() {
        let (_dir, store) = temp_store();
        assert!(store
            .get_cert_pin("mac.local", 5900, "tls")
            .unwrap()
            .is_none());
        let mut pin = sample_pin("mac.local", 5900, "tls", &"aa".repeat(32));
        pin.security_type = Some("VeNCrypt/X509Vnc".into());
        store.save_cert_pin(&pin).unwrap();
        let got = store
            .get_cert_pin("mac.local", 5900, "tls")
            .unwrap()
            .unwrap();
        assert_eq!(got.sha256_spki, pin.sha256_spki);
        assert_eq!(got.subject, "CN=mac.local");
        assert_eq!(got.port, 5900);
        assert_eq!(got.scheme, "tls");

        // Upsert updates last_seen_at.
        let mut updated = got.clone();
        updated.last_seen_at = 222;
        store.save_cert_pin(&updated).unwrap();
        assert_eq!(
            store
                .get_cert_pin("mac.local", 5900, "tls")
                .unwrap()
                .unwrap()
                .last_seen_at,
            222
        );

        store.delete_cert_pin("mac.local", 5900, "tls").unwrap();
        assert!(store
            .get_cert_pin("mac.local", 5900, "tls")
            .unwrap()
            .is_none());
    }

    /// A server can offer VeNCrypt *and* RA2 (wayvnc does). The two keys are
    /// unrelated, so both pins must live side by side for one endpoint and
    /// neither may be returned when the other is asked for, otherwise the
    /// path that was not pinned first sees a "changed" fingerprint and hard
    /// stops on a server that changed nothing.
    #[test]
    fn tls_and_ra2_pins_coexist_without_shadowing() {
        let (_dir, store) = temp_store();
        let tls = sample_pin("pi.local", 5900, "tls", &"aa".repeat(32));
        let ra2 = sample_pin("pi.local", 5900, "ra2", &"bb".repeat(32));
        store.save_cert_pin(&tls).unwrap();
        store.save_cert_pin(&ra2).unwrap();

        assert_eq!(
            store
                .get_cert_pin("pi.local", 5900, "tls")
                .unwrap()
                .unwrap()
                .sha256_spki,
            "aa".repeat(32)
        );
        assert_eq!(
            store
                .get_cert_pin("pi.local", 5900, "ra2")
                .unwrap()
                .unwrap()
                .sha256_spki,
            "bb".repeat(32),
            "saving the TLS pin must not have overwritten the RA2 one"
        );

        let all = store.list_cert_pins("pi.local", 5900).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            all.iter().map(|p| p.scheme.as_str()).collect::<Vec<_>>(),
            ["ra2", "tls"]
        );
    }

    /// Trusting a key under one scheme must not silently vouch for the other.
    #[test]
    fn a_pin_never_satisfies_a_different_scheme() {
        let (_dir, store) = temp_store();
        store
            .save_cert_pin(&sample_pin("pi.local", 5900, "tls", &"aa".repeat(32)))
            .unwrap();

        assert!(
            store
                .get_cert_pin("pi.local", 5900, "ra2")
                .unwrap()
                .is_none(),
            "a TLS pin must not answer an RA2 lookup"
        );
        // An unrecognised scheme string matches nothing rather than aliasing
        // onto a known one.
        assert!(store
            .get_cert_pin("pi.local", 5900, "quantum")
            .unwrap()
            .is_none());
        assert!(store.get_cert_pin("pi.local", 5900, "").unwrap().is_none());
    }

    /// "Forget saved key" means stop trusting the machine, not one of its
    /// keys, so every scheme goes.
    #[test]
    fn deleting_an_endpoint_clears_every_scheme() {
        let (_dir, store) = temp_store();
        store
            .save_cert_pin(&sample_pin("pi.local", 5900, "tls", &"aa".repeat(32)))
            .unwrap();
        store
            .save_cert_pin(&sample_pin("pi.local", 5900, "ra2", &"bb".repeat(32)))
            .unwrap();
        // A different endpoint must survive.
        store
            .save_cert_pin(&sample_pin("pi.local", 5901, "tls", &"cc".repeat(32)))
            .unwrap();

        assert_eq!(store.delete_cert_pins("pi.local", 5900).unwrap(), 2);
        assert!(store.list_cert_pins("pi.local", 5900).unwrap().is_empty());
        assert_eq!(store.list_cert_pins("pi.local", 5901).unwrap().len(), 1);
    }

    /// Issue #111: deleting a host and adding it again (an `.rdp` imported a
    /// second time) met the old host's pin, because pins are keyed by
    /// endpoint and deleting the host left them behind. Deleting the only
    /// host at an endpoint now forgets its keys, in any spelling of the
    /// address; another saved host at the same endpoint keeps them.
    #[test]
    fn deleting_the_last_host_at_an_endpoint_forgets_its_keys() {
        let (_dir, store) = temp_store();
        let host = HostProfile {
            friendly_name: "example rdp".into(),
            address: "Server.Example".into(),
            port: 3392,
            ..HostProfile::for_protocol(ProtocolKind::Rdp)
        };
        store.save_host(&host).unwrap();
        // Stored under the spelling that was dialled, which need not be the
        // library's.
        store
            .save_cert_pin(&sample_pin(
                "server.example",
                3392,
                "rdp-tls",
                &"aa".repeat(32),
            ))
            .unwrap();
        // Another port on the same address is another endpoint.
        store
            .save_cert_pin(&sample_pin(
                "server.example",
                3391,
                "rdp-tls",
                &"bb".repeat(32),
            ))
            .unwrap();

        // Two hosts share the endpoint: deleting one leaves the other trusted.
        let twin = HostProfile {
            id: "twin".into(),
            address: "server.example.".into(),
            ..host.clone()
        };
        store.save_host(&twin).unwrap();
        store.delete_host(&twin.id).unwrap();
        assert_eq!(
            store.list_cert_pins("server.example", 3392).unwrap().len(),
            1
        );

        store.delete_host(&host.id).unwrap();
        assert!(store
            .list_cert_pins("server.example", 3392)
            .unwrap()
            .is_empty());
        assert_eq!(
            store.list_cert_pins("server.example", 3391).unwrap().len(),
            1
        );
    }

    /// "Forget saved key" in the library passes the library's spelling of
    /// the address, which can differ from the one the pin was stored under.
    #[test]
    fn forgetting_an_endpoint_matches_the_address_as_saved_hosts_do() {
        let (_dir, store) = temp_store();
        store
            .save_cert_pin(&sample_pin(
                "server.example",
                3389,
                "rdp-tls",
                &"aa".repeat(32),
            ))
            .unwrap();
        assert_eq!(
            store.delete_cert_pins(" Server.Example. ", 3389).unwrap(),
            1
        );
        assert!(store
            .list_cert_pins("server.example", 3389)
            .unwrap()
            .is_empty());
    }

    /// REGRESSION: a host trusted before the scheme column existed must still
    /// be trusted afterwards.
    ///
    /// Every v1 row was written by the TLS path, so v2 backfills `'tls'`.
    /// Getting this wrong re-prompts for every host the user already trusted,
    /// which looks exactly like the false-mismatch bug the column fixes.
    #[test]
    fn migrating_a_v1_database_preserves_its_pins() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deskvnc.db");

        // Build a v1 database by hand: the v1 schema, one pin, user_version 1.
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.execute(
                "INSERT INTO cert_pins (host, port, sha256_spki, subject, first_trusted_at,
                                        last_seen_at, security_type)
                 VALUES ('192.168.50.152', 5900, ?1, 'CN=raspberrypi', 7, 9, 'VeNCrypt/X509Plain')",
                params!["d2".repeat(32)],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 1i64).unwrap();
        }

        let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
        assert_eq!(
            store
                .conn
                .lock()
                .query_row::<i64, _, _>("PRAGMA user_version", [], |r| r.get(0))
                .unwrap() as usize,
            MIGRATIONS.len(),
            "the database must be fully migrated"
        );

        let got = store
            .get_cert_pin("192.168.50.152", 5900, "tls")
            .unwrap()
            .expect("a pin trusted before the migration must survive it");
        assert_eq!(got.sha256_spki, "d2".repeat(32));
        assert_eq!(got.scheme, "tls", "v1 rows were all TLS pins");
        assert_eq!(got.subject, "CN=raspberrypi");
        assert_eq!(got.first_trusted_at, 7, "first-trusted date is not reset");
        assert_eq!(got.last_seen_at, 9);
        assert_eq!(got.security_type.as_deref(), Some("VeNCrypt/X509Plain"));

        // It is a TLS pin only, RA2 on the same endpoint is still first contact.
        assert!(store
            .get_cert_pin("192.168.50.152", 5900, "ra2")
            .unwrap()
            .is_none());

        // And the migrated table is the real one, still writable per scheme.
        store
            .save_cert_pin(&sample_pin("192.168.50.152", 5900, "ra2", &"11".repeat(32)))
            .unwrap();
        assert_eq!(
            store.list_cert_pins("192.168.50.152", 5900).unwrap().len(),
            2
        );
    }

    /// A database written by v0.10.0 is at `user_version = 2`. Opening it
    /// must leave every host row exactly as it was, and say out loud that it
    /// is a VNC profile.
    ///
    /// This is the test that stands between migration v3 and somebody losing
    /// their saved hosts, so it asserts the whole row rather than the two new
    /// columns: an `ALTER TABLE` that SQLite chose to implement as a rebuild
    /// would be visible here as a changed `created_at` or a lost port.
    #[test]
    fn migrating_a_v2_database_gives_every_host_the_vnc_protocol() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deskvnc.db");

        // Build a v2 database by hand: the v1 and v2 schemas, one host row
        // with the column list v1 had, user_version 2.
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.execute_batch(MIGRATIONS[1]).unwrap();
            conn.execute(
                "INSERT INTO hosts (id, friendly_name, address, port, quality_pref,
                                    scaling_mode, keyboard_mode, passthrough, view_only,
                                    ssh_tunnel, cert_pin, has_password, connect_count,
                                    created_at, updated_at)
                 VALUES ('host-uuid-1', 'Studio iMac', 'studio.local', 5902, 'high',
                         'aspect-fit', 'unicode', 1, 0,
                         '{\"enabled\":true,\"host\":\"jump\"}', 'ab12', 1, 7,
                         1000, 1001)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO history (host_id, connected_at, duration_s, security_type,
                                      disconnect_reason)
                 VALUES ('host-uuid-1', 500, 60, 'VeNCrypt/X509Plain', 'user')",
                [],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 2i64).unwrap();
        }

        let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
        assert_eq!(
            store
                .conn
                .lock()
                .query_row::<i64, _, _>("PRAGMA user_version", [], |r| r.get(0))
                .unwrap() as usize,
            MIGRATIONS.len(),
            "the database must be fully migrated"
        );
        // Bump deliberately when a migration is added, so that adding one
        // is a decision recorded here rather than a silent schema drift.
        // 7: `credentials.vault_*`, a saved credential kept in a password
        // manager.
        assert_eq!(MIGRATIONS.len(), 7);

        let got = store
            .get_host("host-uuid-1")
            .unwrap()
            .expect("a host saved before the migration must survive it");
        assert_eq!(got.friendly_name, "Studio iMac");
        assert_eq!(got.address, "studio.local");
        assert_eq!(got.port, 5902, "the port is not rewritten to 5900");
        assert_eq!(got.quality_pref, "high");
        assert_eq!(got.scaling_mode, "aspect-fit");
        assert_eq!(got.keyboard_mode, "unicode");
        assert!(got.passthrough);
        assert!(got.has_password);
        assert_eq!(got.connect_count, 7);
        assert_eq!(got.created_at, 1000, "the created date is not reset");
        assert_eq!(got.cert_pin.as_deref(), Some("ab12"));
        assert!(got.ssh_tunnel.is_some());

        assert_eq!(got.mac_session, None, "an old row asks, as it always did");
        assert_eq!(got.protocol, "vnc", "every pre-RDP row was a VNC profile");
        assert_eq!(got.protocol_kind(), Some(ProtocolKind::Vnc));
        assert!(
            got.rdp_settings.is_none(),
            "a VNC profile has no RDP settings, and NULL is not '{{}}'"
        );

        // The row is still found by the lookups, and by the VNC one only.
        assert_eq!(
            store
                .find_host_by_address(ProtocolKind::Vnc, "STUDIO.local.", 5902)
                .unwrap()
                .unwrap()
                .id,
            "host-uuid-1"
        );
        assert!(store
            .find_host_by_address(ProtocolKind::Rdp, "studio.local", 5902)
            .unwrap()
            .is_none());

        // And it is still writable through the new column list.
        let mut edited = got.clone();
        edited.friendly_name = "Studio".into();
        store.save_host(&edited).unwrap();
        let again = store.get_host("host-uuid-1").unwrap().unwrap();
        assert_eq!(again.friendly_name, "Studio");
        assert_eq!(again.created_at, 1000);
        assert_eq!(again.protocol, "vnc");

        // The history row backfills the same way.
        let history = store.list_history(Some("host-uuid-1"), 10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].protocol, "vnc");
        assert_eq!(
            history[0].security_type.as_deref(),
            Some("VeNCrypt/X509Plain")
        );
    }

    /// CRITICAL invariant: saving a profile must never write any secret to
    /// the DB file (or its WAL).
    #[test]
    fn no_secrets_in_db_file() {
        // Seven sentinels, one per credential field. The RDP domain and
        // username are not secrets in the way a password is, and they are
        // treated as secrets here anyway: a domain name in a SQLite file is an
        // organisational disclosure, and `StoredCredentials` is the one place
        // any of it belongs.
        let sentinels = [
            "sup3r-s3cret-hunter2-passw0rd",
            "vencrypt-user-sentinel",
            "vencrypt-pass-sentinel",
            "ssh-passphrase-sentinel",
            "rdp-user-sentinel",
            "rdp-domain-sentinel",
            "rdp-pass-sentinel",
        ];
        let secret = sentinels[0];
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(Some(dir.path().to_path_buf())).unwrap();

        let mut host = sample_host("Secret Host", "10.9.9.9");
        host.has_password = true;
        // A profile that carries an RDP blob, so the blob's own bytes are in
        // the file the sentinels are searched for. The domain inside it looks
        // plausible and is not one of the sentinels.
        host.protocol = "rdp".into();
        host.rdp_settings = Some(r#"{"v":1,"domain":"CORP.EXAMPLE","nla":"required"}"#.into());
        store.save_host(&host).unwrap();

        // Store a real credential through the encrypted-file fallback in the
        // same data dir, it must not leak into the DB either.
        let creds = crate::CredentialStore::new_with_file_backend(dir.path().to_path_buf());
        creds.set_kdf_params_for_tests(8, 1, 1);
        creds.unlock("master-pw").unwrap();
        creds
            .save(
                &host.id,
                &crate::StoredCredentials {
                    vnc_password: Some(sentinels[0].to_string()),
                    vencrypt_user: Some(sentinels[1].to_string()),
                    vencrypt_pass: Some(sentinels[2].to_string()),
                    ssh_passphrase: Some(sentinels[3].to_string()),
                    rdp_user: Some(sentinels[4].to_string()),
                    rdp_domain: Some(sentinels[5].to_string()),
                    rdp_password: Some(sentinels[6].to_string()),
                    ssh_user: None,
                    ssh_password: None,
                    rdg_password: None,
                    sftp_user: None,
                    sftp_password: None,
                    secret: None,
                },
            )
            .unwrap();
        // A saved credential's secret goes the same way, never into its row.
        crate::save_credential_profile(
            &store,
            &creds,
            &crate::CredentialProfile {
                name: "Shared".into(),
                username: Some("shared-user".into()),
                ..Default::default()
            },
            Some("shared-credential-secret-sentinel"),
        )
        .unwrap();
        // A credential kept in a password manager: its item id is in the row,
        // and a secret sent with it is refused rather than stored anywhere.
        let vault_item_id = "0e9a1c2e-1111-4222-8333-444455556666";
        let in_vault = crate::CredentialProfile {
            name: "Front desk".into(),
            vault: Some(crate::VaultRef {
                provider: "bitwarden".into(),
                item_id: vault_item_id.into(),
                item_name: Some("Front desk".into()),
            }),
            ..Default::default()
        };
        assert!(crate::save_credential_profile(
            &store,
            &creds,
            &in_vault,
            Some("vault-credential-secret-sentinel")
        )
        .is_err());
        crate::save_credential_profile(&store, &creds, &in_vault, None).unwrap();

        store.checkpoint().unwrap();
        let mut blob = Vec::new();
        for name in [
            "deskvnc.db",
            "deskvnc.db-wal",
            "deskvnc.db-shm",
            "credentials.enc",
        ] {
            if let Ok(bytes) = std::fs::read(dir.path().join(name)) {
                blob.extend_from_slice(&bytes);
            }
        }
        assert!(!blob.is_empty());
        for sentinel in sentinels {
            let needle = sentinel.as_bytes();
            let found = blob.windows(needle.len()).any(|w| w == needle);
            assert!(
                !found,
                "{sentinel} must never appear in the DB or credential file"
            );
        }
        // The profile's own RDP blob is in there, which is what proves the
        // search above is looking at the right bytes.
        assert!(blob
            .windows(b"CORP.EXAMPLE".len())
            .any(|w| w == b"CORP.EXAMPLE"));
        let _ = secret;
        let needle = b"shared-credential-secret-sentinel";
        assert!(!blob.windows(needle.len()).any(|w| w == needle));
        let needle = b"vault-credential-secret-sentinel";
        assert!(!blob.windows(needle.len()).any(|w| w == needle));
        assert!(
            blob.windows(vault_item_id.len())
                .any(|w| w == vault_item_id.as_bytes()),
            "the vault credential's item id is in the row"
        );
        assert!(
            blob.windows(b"shared-user".len())
                .any(|w| w == b"shared-user"),
            "the shared credential's row is in the file searched"
        );
    }

    /// A database written by 0.36 is at `user_version = 4`. Opening it adds
    /// the saved credentials table and leaves every host keeping its own
    /// credential, which is what each of them did. Hosts written then are
    /// still listed, editable and linkable afterwards.
    #[test]
    fn migrating_a_v4_database_keeps_every_host_on_its_own_credential() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deskvnc.db");
        {
            let conn = Connection::open(&db).unwrap();
            for sql in &MIGRATIONS[..4] {
                conn.execute_batch(sql).unwrap();
            }
            conn.execute(
                "INSERT INTO hosts (id, friendly_name, address, port, has_password, protocol,
                                    ssh_settings, created_at, updated_at)
                 VALUES ('ssh-1', 'Build box', 'build.example.com', 22, 1, 'ssh',
                         '{\"v\":1,\"auth\":\"password\"}', 1000, 1001)",
                [],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 4i64).unwrap();
        }

        let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
        assert_eq!(
            store
                .conn
                .lock()
                .query_row::<i64, _, _>("PRAGMA user_version", [], |r| r.get(0))
                .unwrap() as usize,
            MIGRATIONS.len()
        );
        let got = store.get_host("ssh-1").unwrap().unwrap();
        assert_eq!(
            got.credential_id, None,
            "every old host keeps its own credential"
        );
        assert_eq!(got.created_at, 1000);
        assert!(got.has_password);
        assert!(got.ssh_settings.is_some());
        assert!(store.list_credentials().unwrap().is_empty());

        // And it can be pointed at a saved credential now.
        let cred = crate::CredentialProfile {
            name: "Build".into(),
            ..Default::default()
        };
        store.save_credential(&cred).unwrap();
        let mut linked = got.clone();
        linked.credential_id = Some(cred.id.clone());
        store.save_host(&linked).unwrap();
        assert_eq!(
            store.get_host("ssh-1").unwrap().unwrap().credential_id,
            Some(cred.id.clone())
        );
        assert_eq!(
            store.hosts_using_credential(&cred.id).unwrap(),
            vec![("ssh-1".to_string(), "Build box".to_string())]
        );

        // An empty id from a webview is "no credential", not a dangling link.
        linked.credential_id = Some(String::new());
        store.save_host(&linked).unwrap();
        assert_eq!(
            store.get_host("ssh-1").unwrap().unwrap().credential_id,
            None
        );
    }

    /// A database written by a build with saved credentials is at
    /// `user_version = 6`. Opening it adds the password manager columns and
    /// leaves every saved credential in DeskVNC, with its secret flag, and
    /// every host linked to it as it was.
    #[test]
    fn migrating_a_v6_database_keeps_every_saved_credential_in_deskvnc() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deskvnc.db");
        {
            let conn = Connection::open(&db).unwrap();
            for sql in &MIGRATIONS[..6] {
                conn.execute_batch(sql).unwrap();
            }
            conn.execute(
                "INSERT INTO credentials (id, name, kind, username, has_secret)
                 VALUES ('cred-1', 'Office admin', 'password', 'admin', 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO hosts (id, friendly_name, address, port, has_password, protocol,
                                    credential_id, created_at, updated_at)
                 VALUES ('rdp-1', 'Front desk', 'desk.example.com', 3389, 0, 'rdp',
                         'cred-1', 1000, 1001)",
                [],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 6i64).unwrap();
        }

        let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
        assert_eq!(
            store
                .conn
                .lock()
                .query_row::<i64, _, _>("PRAGMA user_version", [], |r| r.get(0))
                .unwrap() as usize,
            MIGRATIONS.len()
        );
        let got = store.get_host("rdp-1").unwrap().unwrap();
        assert_eq!(
            got.credential_id.as_deref(),
            Some("cred-1"),
            "the saved credential link survives"
        );
        assert_eq!(got.created_at, 1000);
        let cred = store.get_credential("cred-1").unwrap().unwrap();
        assert!(cred.has_secret, "its password is still DeskVNC's");
        assert_eq!(cred.username.as_deref(), Some("admin"));
        assert_eq!(cred.vault, None, "no old credential moves to a vault");
    }

    fn vault_ref() -> crate::VaultRef {
        crate::VaultRef {
            provider: "bitwarden".into(),
            item_id: "0e9a1c2e-1111-4222-8333-444455556666".into(),
            item_name: Some("Front desk".into()),
        }
    }

    /// The item a credential is kept in is stored and read back, with no user
    /// name, domain or secret flag of its own whatever was sent, and going
    /// back to DeskVNC clears all three columns.
    #[test]
    fn a_vault_credential_round_trips_and_switching_back_clears_it() {
        let (_dir, store) = temp_store();
        let mut cred = crate::CredentialProfile {
            name: "Front desk".into(),
            username: Some("ignored".into()),
            domain: Some("IGNORED".into()),
            key_path: Some("/ignored".into()),
            has_secret: true,
            vault: Some(crate::VaultRef {
                provider: " bitwarden ".into(),
                item_name: Some("  ".into()),
                ..vault_ref()
            }),
            ..Default::default()
        };
        store.save_credential(&cred).unwrap();
        let got = store.get_credential(&cred.id).unwrap().unwrap();
        assert_eq!(
            got.vault,
            Some(crate::VaultRef {
                item_name: None,
                ..vault_ref()
            }),
            "trimmed, and a blank name is no name"
        );
        assert_eq!(got.username, None);
        assert_eq!(got.domain, None);
        assert_eq!(got.key_path, None);
        assert!(!got.has_secret);

        cred.vault = Some(vault_ref());
        store.save_credential(&cred).unwrap();
        assert_eq!(
            store.get_credential(&cred.id).unwrap().unwrap().vault,
            Some(vault_ref())
        );

        cred.vault = None;
        cred.username = Some("admin".into());
        cred.has_secret = false;
        store.save_credential(&cred).unwrap();
        let back = store.get_credential(&cred.id).unwrap().unwrap();
        assert_eq!(back.vault, None);
        assert_eq!(back.username.as_deref(), Some("admin"));
        let columns: (Option<String>, Option<String>, Option<String>) = store
            .conn
            .lock()
            .query_row(
                "SELECT vault_provider, vault_item_id, vault_item_name FROM credentials
                 WHERE id = ?1",
                [&cred.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(columns, (None, None, None));
    }

    /// A row with only one of provider and item id (a hand edit, or a write
    /// cut short) is not a vault credential: it reads as a DeskVNC one, which
    /// has no secret, so its hosts ask rather than sign in as someone.
    #[test]
    fn a_half_written_vault_row_reads_as_deskvnc() {
        let (_dir, store) = temp_store();
        for (n, (provider, item)) in [
            (Some("bitwarden"), None),
            (None, Some("item-1")),
            (Some("bitwarden"), Some("  ")),
            (Some(" "), Some("item-1")),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("half-{n}");
            store
                .conn
                .lock()
                .execute(
                    "INSERT INTO credentials (id, name, kind, has_secret, vault_provider,
                                              vault_item_id, vault_item_name)
                     VALUES (?1, 'Half', 'password', 0, ?2, ?3, 'Item')",
                    params![id, provider, item],
                )
                .unwrap();
            let got = store.get_credential(&id).unwrap().unwrap();
            assert_eq!(got.vault, None, "{provider:?} {item:?}");
            assert!(!got.has_secret);
        }
        assert_eq!(store.list_credentials().unwrap().len(), 4);
    }

    /// What an older build leaves when it turns a vault credential into an SSH
    /// key: it does not know the vault columns, so they stay filled in.
    #[test]
    fn a_key_row_with_vault_columns_left_over_reads_as_a_key() {
        let (_dir, store) = temp_store();
        store
            .conn
            .lock()
            .execute(
                "INSERT INTO credentials (id, name, kind, key_path, has_secret, vault_provider,
                                          vault_item_id, vault_item_name)
                 VALUES ('was-vault', 'Front desk', 'ssh-key', 'C:/keys/id_ed25519', 1,
                         'bitwarden', 'item-1', 'Front desk')",
                [],
            )
            .unwrap();
        let got = store.get_credential("was-vault").unwrap().unwrap();
        assert_eq!(got.vault, None);
        assert_eq!(got.kind, "ssh-key");
        assert_eq!(got.key_path.as_deref(), Some("C:/keys/id_ed25519"));
        assert!(got.has_secret);
    }

    #[test]
    fn save_credential_refuses_a_key_or_an_empty_item_in_a_vault() {
        let (_dir, store) = temp_store();
        let key = crate::CredentialProfile {
            name: "Lab key".into(),
            kind: "ssh-key".into(),
            vault: Some(vault_ref()),
            ..Default::default()
        };
        let err = store.save_credential(&key).unwrap_err().to_string();
        assert_eq!(
            err,
            "invalid data: a credential kept in a password manager signs in with a password, not an SSH key"
        );
        for (provider, item_id) in [("", "item-1"), ("bitwarden", " ")] {
            let empty = crate::CredentialProfile {
                name: "Front desk".into(),
                vault: Some(crate::VaultRef {
                    provider: provider.into(),
                    item_id: item_id.into(),
                    item_name: None,
                }),
                ..Default::default()
            };
            let err = store.save_credential(&empty).unwrap_err().to_string();
            assert_eq!(
                err,
                "invalid data: a credential kept in a password manager needs an item"
            );
        }
        assert!(store.list_credentials().unwrap().is_empty());
    }
}
