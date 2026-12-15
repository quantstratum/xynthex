//! SQLite-backed persistence for public accounts, sessions, API keys,
//! admin bot configuration, and audit events.

use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use xynthex_gateway::auth::{AccountRole, KeyScope, default_scopes};

/// First dynamically allocated public `AccountId` (leaving `0..99_999`
/// reserved for internal bots, system accounts, and static test accounts).
pub const FIRST_PUBLIC_ACCOUNT_ID: u32 = 100_000;

/// Default guest idle expiration window (24 hours).
pub const GUEST_TTL_SECS: u64 = 24 * 60 * 60;

/// Default web session lifetime for Google accounts (7 days).
pub const GOOGLE_SESSION_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Default starting cash balance in micro-USDC (`10_000_000.000000` = 10M USDC).
pub const DEFAULT_INITIAL_CASH: i64 = 10_000_000_000_000;

/// Default starting base asset balance in lots (`100_000`).
pub const DEFAULT_INITIAL_BASE: i64 = 100_000;

/// Maximum cumulative endowment per account (matches core `MAX_EXTERNAL_ENDOWMENT`).
pub const MAX_DEPOSIT_AMOUNT: i64 = 1_000_000_000_000_000;

/// Storage error returned by [`AuthDb`].
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// Underlying SQLite error.
    #[error("sqlite error: {0}")]
    Sql(#[from] rusqlite::Error),
    /// Monotonic account ID sequence exceeded `u32::MAX - 1`.
    #[error("account id space exhausted")]
    AccountIdExhausted,
    /// Invalid stored enum value or integer conversion.
    #[error("invalid stored value: {0}")]
    InvalidData(&'static str),
}

/// Kind of user account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserKind {
    /// Authenticated via Google OIDC.
    Google,
    /// Temporary guest account deleted on logout or after 24h inactivity.
    Guest,
}

impl UserKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Guest => "guest",
        }
    }

    fn parse(s: &str) -> Result<Self, DbError> {
        match s {
            "google" => Ok(Self::Google),
            "guest" => Ok(Self::Guest),
            _ => Err(DbError::InvalidData("user.kind")),
        }
    }
}

/// Stored user record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRecord {
    /// Internal UUID.
    pub id: String,
    /// Strictly monotonic core `AccountId` (never reused).
    pub account_id: u32,
    /// Google or temporary guest.
    pub kind: UserKind,
    /// Google OIDC `sub` claim (if `Google`).
    pub google_sub: Option<String>,
    /// Verified email (if `Google`).
    pub email: Option<String>,
    /// Display name.
    pub display_name: Option<String>,
    /// Trading role (`retail` or `market_maker`).
    pub role: AccountRole,
    /// Default cancel-on-disconnect preference.
    pub cancel_on_disconnect: bool,
    /// Preferred initial cash balance in quanta.
    pub preferred_cash: i64,
    /// Preferred initial base balance in lots.
    pub preferred_base: i64,
    /// Whether this user has admin privileges.
    pub is_admin: bool,
    /// Last activity UNIX timestamp in seconds.
    pub last_seen_at: u64,
    /// Expiration UNIX timestamp in seconds (guests only).
    pub expires_at: Option<u64>,
    /// Creation UNIX timestamp in seconds.
    pub created_at: u64,
}

/// Stored API key metadata (never contains the signed plaintext token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(description = "A stored API key; never its token. Field names are `snake_case`.")]
pub struct ApiKeyRecord {
    /// Key identifier (matches Ed25519 token `jti`).
    pub id: String,
    /// Owning user UUID.
    pub user_id: String,
    /// Human-readable label.
    pub label: String,
    /// Short non-secret prefix for display.
    pub prefix: String,
    /// The token's last four characters, so the owner can tell keys apart:
    /// the prefix is the start of the encoded claims, the same for every key
    /// of an account. Empty for a key minted before it was recorded. The
    /// full token is never stored.
    #[serde(default)]
    #[schema(required = true)]
    pub suffix: String,
    /// Role encoded in the token.
    #[schema(value_type = crate::openapi::Role)]
    pub role: AccountRole,
    /// What the key may do (issue #25): `trade` (the REST, WebSocket, FIX
    /// and SBE APIs) and `account` (the account routes with the key as
    /// bearer). A key minted before scopes existed is `trade` only.
    #[serde(default = "default_scopes")]
    #[schema(value_type = Vec<crate::openapi::Scope>)]
    pub scopes: Vec<KeyScope>,
    /// Expiration UNIX timestamp in seconds.
    pub expires_at: u64,
    /// Revocation UNIX timestamp in seconds, if revoked.
    #[schema(required = true)]
    pub revoked_at: Option<u64>,
    /// Creation UNIX timestamp in seconds.
    pub created_at: u64,
}

/// Admin-managed liquidity bot configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminBotConfig {
    /// Minimum active market-maker bots (>= 1).
    pub makers: u32,
    /// Minimum active taker / noise-trader bots (>= 1).
    pub takers: u32,
    /// Last update UNIX timestamp in seconds.
    pub updated_at: u64,
}

impl Default for AdminBotConfig {
    fn default() -> Self {
        Self {
            makers: 5,
            takers: 50,
            updated_at: 0,
        }
    }
}

/// Thread-safe SQLite store for `xynthex-auth`.
#[derive(Clone)]
pub struct AuthDb {
    conn: Arc<Mutex<Connection>>,
}

impl std::fmt::Debug for AuthDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthDb").finish_non_exhaustive()
    }
}

impl AuthDb {
    /// Opens (or creates) the SQLite database at `path` and runs schema initialization.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] if the database cannot be opened or migrated.
    pub fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// Opens an in-memory SQLite database (for unit and integration tests).
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] if schema initialization fails.
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, DbError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;

             CREATE TABLE IF NOT EXISTS account_seq (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 next_account_id INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO account_seq (id, next_account_id) VALUES (1, 100000);

             CREATE TABLE IF NOT EXISTS users (
                 id TEXT PRIMARY KEY,
                 account_id INTEGER UNIQUE NOT NULL,
                 kind TEXT NOT NULL CHECK (kind IN ('google', 'guest')),
                 google_sub TEXT UNIQUE,
                 email TEXT,
                 display_name TEXT,
                 role TEXT NOT NULL CHECK (role IN ('retail', 'market_maker', 'admin')),
                 cancel_on_disconnect INTEGER NOT NULL DEFAULT 1,
                 preferred_cash INTEGER NOT NULL,
                 preferred_base INTEGER NOT NULL,
                 is_admin INTEGER NOT NULL DEFAULT 0,
                 last_seen_at INTEGER NOT NULL,
                 expires_at INTEGER,
                 created_at INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS web_sessions (
                 id TEXT PRIMARY KEY,
                 user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 session_hash BLOB UNIQUE NOT NULL,
                 expires_at INTEGER NOT NULL,
                 created_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_web_sessions_user ON web_sessions(user_id);

             CREATE TABLE IF NOT EXISTS api_keys (
                 id TEXT PRIMARY KEY,
                 user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                 label TEXT NOT NULL,
                 prefix TEXT NOT NULL,
                 role TEXT NOT NULL CHECK (role IN ('retail', 'market_maker', 'admin')),
                 expires_at INTEGER NOT NULL,
                 revoked_at INTEGER,
                 created_at INTEGER NOT NULL,
                 suffix TEXT NOT NULL DEFAULT '',
                 scopes TEXT NOT NULL DEFAULT 'trade'
             );
             CREATE INDEX IF NOT EXISTS idx_api_keys_user ON api_keys(user_id);

             CREATE TABLE IF NOT EXISTS oauth_states (
                 state TEXT PRIMARY KEY,
                 code_verifier TEXT NOT NULL,
                 expires_at INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS admin_config (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 makers INTEGER NOT NULL,
                 takers INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO admin_config (id, makers, takers, updated_at)
             VALUES (1, 5, 50, 0);

             CREATE TABLE IF NOT EXISTS audit_log (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 user_id TEXT,
                 account_id INTEGER,
                 action TEXT NOT NULL,
                 detail TEXT NOT NULL,
                 created_at INTEGER NOT NULL
             );",
        )?;
        // A database created before the key suffix was recorded has no
        // `suffix` column (`CREATE TABLE IF NOT EXISTS` keeps the old
        // table): it is added, empty for the keys already minted.
        Self::add_api_key_column(&conn, "suffix", "TEXT NOT NULL DEFAULT ''")?;
        // Nor, before scopes (issue #25), a `scopes` column: the keys
        // already minted are `trade` only, as their tokens say.
        Self::add_api_key_column(&conn, "scopes", "TEXT NOT NULL DEFAULT 'trade'")?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Adds `column` to `api_keys` unless it is there.
    fn add_api_key_column(conn: &Connection, column: &str, ddl: &str) -> Result<(), DbError> {
        let has: bool = conn.query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('api_keys') WHERE name = ?1",
            params![column],
            |row| row.get(0),
        )?;
        if !has {
            conn.execute(
                &format!("ALTER TABLE api_keys ADD COLUMN {column} {ddl}"),
                [],
            )?;
        }
        Ok(())
    }

    fn alloc_account_id(tx: &rusqlite::Transaction<'_>) -> Result<u32, DbError> {
        let next: i64 = tx.query_row(
            "SELECT next_account_id FROM account_seq WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let id = u32::try_from(next).map_err(|_| DbError::AccountIdExhausted)?;
        if id == u32::MAX {
            return Err(DbError::AccountIdExhausted);
        }
        let updated = i64::from(id) + 1;
        tx.execute(
            "UPDATE account_seq SET next_account_id = ?1 WHERE id = 1",
            params![updated],
        )?;
        Ok(id)
    }

    /// Creates a new temporary guest user with a fresh monotonic `AccountId`
    /// and a 24-hour idle expiration window.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure or account ID exhaustion.
    pub fn create_guest(&self, now: u64) -> Result<UserRecord, DbError> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let account_id = Self::alloc_account_id(&tx)?;
        let id = Uuid::new_v4().to_string();
        let expires_at = now.saturating_add(GUEST_TTL_SECS);
        let now_i = to_i64(now)?;
        let exp_i = to_i64(expires_at)?;
        tx.execute(
            "INSERT INTO users (
                id, account_id, kind, google_sub, email, display_name,
                role, cancel_on_disconnect, preferred_cash, preferred_base,
                is_admin, last_seen_at, expires_at, created_at
             ) VALUES (?1, ?2, 'guest', NULL, NULL, ?3, 'retail', 1, ?4, ?5, 0, ?6, ?7, ?6)",
            params![
                id,
                i64::from(account_id),
                format!("Guest #{account_id}"),
                DEFAULT_INITIAL_CASH,
                DEFAULT_INITIAL_BASE,
                now_i,
                exp_i,
            ],
        )?;
        tx.execute(
            "INSERT INTO audit_log (user_id, account_id, action, detail, created_at)
             VALUES (?1, ?2, 'guest_created', '{}', ?3)",
            params![id, i64::from(account_id), now_i],
        )?;
        tx.commit()?;
        Ok(UserRecord {
            id,
            account_id,
            kind: UserKind::Guest,
            google_sub: None,
            email: None,
            display_name: Some(format!("Guest #{account_id}")),
            role: AccountRole::Retail,
            cancel_on_disconnect: true,
            preferred_cash: DEFAULT_INITIAL_CASH,
            preferred_base: DEFAULT_INITIAL_BASE,
            is_admin: false,
            last_seen_at: now,
            expires_at: Some(expires_at),
            created_at: now,
        })
    }

    /// Loads or creates a Google OIDC user, allocating a monotonic `AccountId`
    /// on first login and refreshing `is_admin` / profile metadata on subsequent logins.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure or account ID exhaustion.
    pub fn upsert_google_user(
        &self,
        google_sub: &str,
        email: &str,
        display_name: Option<&str>,
        is_admin: bool,
        now: u64,
    ) -> Result<(UserRecord, bool), DbError> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let now_i = to_i64(now)?;
        let existing = tx
            .query_row(
                "SELECT id, account_id, kind, google_sub, email, display_name,
                        role, cancel_on_disconnect, preferred_cash, preferred_base,
                        is_admin, last_seen_at, expires_at, created_at
                 FROM users WHERE google_sub = ?1",
                params![google_sub],
                row_to_user,
            )
            .optional()?;
        if let Some(mut user) = existing {
            tx.execute(
                "UPDATE users
                 SET email = ?1, display_name = COALESCE(?2, display_name),
                     is_admin = ?3, last_seen_at = ?4
                 WHERE id = ?5",
                params![email, display_name, i64::from(is_admin), now_i, user.id],
            )?;
            tx.commit()?;
            user.email = Some(email.to_owned());
            if let Some(name) = display_name {
                user.display_name = Some(name.to_owned());
            }
            user.is_admin = is_admin;
            user.last_seen_at = now;
            return Ok((user, false));
        }

        let account_id = Self::alloc_account_id(&tx)?;
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO users (
                id, account_id, kind, google_sub, email, display_name,
                role, cancel_on_disconnect, preferred_cash, preferred_base,
                is_admin, last_seen_at, expires_at, created_at
             ) VALUES (?1, ?2, 'google', ?3, ?4, ?5, 'retail', 1, ?6, ?7, ?8, ?9, NULL, ?9)",
            params![
                id,
                i64::from(account_id),
                google_sub,
                email,
                display_name,
                DEFAULT_INITIAL_CASH,
                DEFAULT_INITIAL_BASE,
                i64::from(is_admin),
                now_i,
            ],
        )?;
        tx.execute(
            "INSERT INTO audit_log (user_id, account_id, action, detail, created_at)
             VALUES (?1, ?2, 'google_created', '{}', ?3)",
            params![id, i64::from(account_id), now_i],
        )?;
        tx.commit()?;
        Ok((
            UserRecord {
                id,
                account_id,
                kind: UserKind::Google,
                google_sub: Some(google_sub.to_owned()),
                email: Some(email.to_owned()),
                display_name: display_name.map(str::to_owned),
                role: AccountRole::Retail,
                cancel_on_disconnect: true,
                preferred_cash: DEFAULT_INITIAL_CASH,
                preferred_base: DEFAULT_INITIAL_BASE,
                is_admin,
                last_seen_at: now,
                expires_at: None,
                created_at: now,
            },
            true,
        ))
    }

    /// Creates a new web session for `user_id` and returns the raw opaque session token.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn create_session(
        &self,
        user_id: &str,
        ttl_secs: u64,
        now: u64,
    ) -> Result<String, DbError> {
        let token = random_hex_token();
        let hash = blake3::hash(token.as_bytes());
        let id = Uuid::new_v4().to_string();
        let now_i = to_i64(now)?;
        let exp_i = to_i64(now.saturating_add(ttl_secs))?;
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "INSERT INTO web_sessions (id, user_id, session_hash, expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, user_id, hash.as_bytes().as_slice(), exp_i, now_i],
        )?;
        Ok(token)
    }

    /// Resolves an active web session token, sliding guest inactivity expiry
    /// forward by 24 hours on every valid access.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn resolve_session(
        &self,
        raw_token: &str,
        now: u64,
    ) -> Result<Option<UserRecord>, DbError> {
        let hash = blake3::hash(raw_token.as_bytes());
        let now_i = to_i64(now)?;
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let found: Option<(String, UserRecord)> = tx
            .query_row(
                "SELECT s.id, u.id, u.account_id, u.kind, u.google_sub, u.email, u.display_name,
                        u.role, u.cancel_on_disconnect, u.preferred_cash, u.preferred_base,
                        u.is_admin, u.last_seen_at, u.expires_at, u.created_at
                 FROM web_sessions s
                 JOIN users u ON u.id = s.user_id
                 WHERE s.session_hash = ?1 AND s.expires_at > ?2",
                params![hash.as_bytes().as_slice(), now_i],
                |row| {
                    let sid: String = row.get(0)?;
                    let user = row_to_user_offset(row, 1)?;
                    Ok((sid, user))
                },
            )
            .optional()?;
        let Some((session_id, mut user)) = found else {
            return Ok(None);
        };
        if user.kind == UserKind::Guest && user.expires_at.is_some_and(|exp| exp <= now) {
            return Ok(None);
        }
        if user.kind == UserKind::Guest {
            let new_exp = now.saturating_add(GUEST_TTL_SECS);
            let new_exp_i = to_i64(new_exp)?;
            tx.execute(
                "UPDATE users SET last_seen_at = ?1, expires_at = ?2 WHERE id = ?3",
                params![now_i, new_exp_i, user.id],
            )?;
            tx.execute(
                "UPDATE web_sessions SET expires_at = ?1 WHERE id = ?2",
                params![new_exp_i, session_id],
            )?;
            user.expires_at = Some(new_exp);
        } else {
            tx.execute(
                "UPDATE users SET last_seen_at = ?1 WHERE id = ?2",
                params![now_i, user.id],
            )?;
        }
        user.last_seen_at = now;
        tx.commit()?;
        Ok(Some(user))
    }

    /// Deletes a web session; if the owning user is a temporary guest, also
    /// deletes the guest user (and cascading API keys) and returns its `account_id`.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn logout_session(&self, raw_token: &str, now: u64) -> Result<Option<u32>, DbError> {
        let hash = blake3::hash(raw_token.as_bytes());
        let now_i = to_i64(now)?;
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let found: Option<(String, u32, String)> = tx
            .query_row(
                "SELECT u.id, u.account_id, u.kind
                 FROM web_sessions s
                 JOIN users u ON u.id = s.user_id
                 WHERE s.session_hash = ?1",
                params![hash.as_bytes().as_slice()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        tx.execute(
            "DELETE FROM web_sessions WHERE session_hash = ?1",
            params![hash.as_bytes().as_slice()],
        )?;
        let mut revoked_account = None;
        if let Some((user_id, account_id, kind)) = found
            && kind == UserKind::Guest.as_str()
        {
            tx.execute("DELETE FROM users WHERE id = ?1", params![user_id])?;
            tx.execute(
                "INSERT INTO audit_log (user_id, account_id, action, detail, created_at)
                 VALUES (?1, ?2, 'guest_deleted_logout', '{}', ?3)",
                params![user_id, i64::from(account_id), now_i],
            )?;
            revoked_account = Some(account_id);
        }
        tx.commit()?;
        Ok(revoked_account)
    }

    /// Deletes all expired temporary guest accounts and returns their retired `account_id`s.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn reap_expired_guests(&self, now: u64) -> Result<Vec<u32>, DbError> {
        let now_i = to_i64(now)?;
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let expired: Vec<(String, u32)> = {
            let mut stmt = tx.prepare(
                "SELECT id, account_id FROM users
                 WHERE kind = 'guest' AND expires_at IS NOT NULL AND expires_at <= ?1",
            )?;
            let rows = stmt.query_map(params![now_i], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };
        let mut accounts = Vec::with_capacity(expired.len());
        for (uid, acc) in expired {
            tx.execute("DELETE FROM users WHERE id = ?1", params![uid])?;
            tx.execute(
                "INSERT INTO audit_log (user_id, account_id, action, detail, created_at)
                 VALUES (?1, ?2, 'guest_reaped_idle', '{}', ?3)",
                params![uid, i64::from(acc), now_i],
            )?;
            accounts.push(acc);
        }
        tx.execute(
            "DELETE FROM oauth_states WHERE expires_at <= ?1",
            params![now_i],
        )?;
        tx.execute(
            "DELETE FROM web_sessions WHERE expires_at <= ?1",
            params![now_i],
        )?;
        tx.commit()?;
        Ok(accounts)
    }

    /// Updates a user's trading profile (`retail` / `market_maker`) and
    /// `cancel_on_disconnect` default.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn update_account_prefs(
        &self,
        user_id: &str,
        role: Option<AccountRole>,
        cancel_on_disconnect: Option<bool>,
    ) -> Result<(), DbError> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(r) = role {
            let safe_role = match r {
                AccountRole::MarketMaker => "market_maker",
                AccountRole::Retail | AccountRole::Admin => "retail",
            };
            conn.execute(
                "UPDATE users SET role = ?1 WHERE id = ?2",
                params![safe_role, user_id],
            )?;
        }
        if let Some(cod) = cancel_on_disconnect {
            conn.execute(
                "UPDATE users SET cancel_on_disconnect = ?1 WHERE id = ?2",
                params![i64::from(cod), user_id],
            )?;
        }
        Ok(())
    }

    /// Inserts a newly issued API key metadata record.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn insert_api_key(&self, key: &ApiKeyRecord) -> Result<(), DbError> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "INSERT INTO api_keys (id, user_id, label, prefix, role, expires_at, revoked_at, created_at, suffix, scopes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9)",
            params![
                key.id,
                key.user_id,
                key.label,
                key.prefix,
                role_to_str(key.role),
                to_i64(key.expires_at)?,
                to_i64(key.created_at)?,
                key.suffix,
                scopes_to_str(&key.scopes),
            ],
        )?;
        Ok(())
    }

    /// Lists all active (non-revoked) API keys belonging to `user_id`.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn list_api_keys(&self, user_id: &str) -> Result<Vec<ApiKeyRecord>, DbError> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT id, user_id, label, prefix, role, expires_at, revoked_at, created_at, suffix, scopes
             FROM api_keys
             WHERE user_id = ?1 AND revoked_at IS NULL
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![user_id], row_to_api_key)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// One API key by its id (the token's `jti`), revoked or not; `None`
    /// when there is no such key (never minted, or its user was deleted).
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn get_api_key(&self, key_id: &str) -> Result<Option<ApiKeyRecord>, DbError> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(conn
            .query_row(
                "SELECT id, user_id, label, prefix, role, expires_at, revoked_at, created_at, suffix, scopes
                 FROM api_keys WHERE id = ?1",
                params![key_id],
                row_to_api_key,
            )
            .optional()?)
    }

    /// One user by id.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn get_user(&self, user_id: &str) -> Result<Option<UserRecord>, DbError> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(conn
            .query_row(
                "SELECT id, account_id, kind, google_sub, email, display_name,
                        role, cancel_on_disconnect, preferred_cash, preferred_base,
                        is_admin, last_seen_at, expires_at, created_at
                 FROM users WHERE id = ?1",
                params![user_id],
                row_to_user,
            )
            .optional()?)
    }

    /// Marks an API key as revoked if owned by `user_id`. Returns `true` if a row was updated.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn revoke_api_key(&self, user_id: &str, key_id: &str, now: u64) -> Result<bool, DbError> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE api_keys SET revoked_at = ?1
             WHERE id = ?2 AND user_id = ?3 AND revoked_at IS NULL",
            params![to_i64(now)?, key_id, user_id],
        )?;
        Ok(changed > 0)
    }

    /// Stores a short-lived Google OAuth PKCE state + verifier.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn store_oauth_state(
        &self,
        state: &str,
        code_verifier: &str,
        expires_at: u64,
    ) -> Result<(), DbError> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "INSERT INTO oauth_states (state, code_verifier, expires_at) VALUES (?1, ?2, ?3)",
            params![state, code_verifier, to_i64(expires_at)?],
        )?;
        Ok(())
    }

    /// Consumes a Google OAuth state token if present and unexpired, returning its PKCE verifier.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn consume_oauth_state(&self, state: &str, now: u64) -> Result<Option<String>, DbError> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        let found: Option<(String, i64)> = tx
            .query_row(
                "SELECT code_verifier, expires_at FROM oauth_states WHERE state = ?1",
                params![state],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        tx.execute("DELETE FROM oauth_states WHERE state = ?1", params![state])?;
        tx.commit()?;
        let now_i = to_i64(now)?;
        Ok(found.and_then(|(verifier, exp)| (exp > now_i).then_some(verifier)))
    }

    /// Reads the current admin bot configuration.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn get_admin_config(&self) -> Result<AdminBotConfig, DbError> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let row = conn.query_row(
            "SELECT makers, takers, updated_at FROM admin_config WHERE id = 1",
            [],
            |r| {
                let makers: i64 = r.get(0)?;
                let takers: i64 = r.get(1)?;
                let updated: i64 = r.get(2)?;
                Ok(AdminBotConfig {
                    makers: u32::try_from(makers).unwrap_or(5).max(1),
                    takers: u32::try_from(takers).unwrap_or(50).max(1),
                    updated_at: u64::try_from(updated).unwrap_or(0),
                })
            },
        )?;
        Ok(row)
    }

    /// Updates the admin bot configuration (`makers >= 1`, `takers >= 1`).
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn set_admin_config(
        &self,
        makers: u32,
        takers: u32,
        actor_user_id: &str,
        now: u64,
    ) -> Result<AdminBotConfig, DbError> {
        let makers = makers.clamp(1, 50);
        let takers = takers.clamp(1, 2_000);
        let now_i = to_i64(now)?;
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE admin_config SET makers = ?1, takers = ?2, updated_at = ?3 WHERE id = 1",
            params![i64::from(makers), i64::from(takers), now_i],
        )?;
        let detail = format!("{{\"makers\":{makers},\"takers\":{takers}}}");
        tx.execute(
            "INSERT INTO audit_log (user_id, account_id, action, detail, created_at)
             VALUES (?1, NULL, 'admin_bot_config_updated', ?2, ?3)",
            params![actor_user_id, detail, now_i],
        )?;
        tx.commit()?;
        Ok(AdminBotConfig {
            makers,
            takers,
            updated_at: now,
        })
    }

    /// The audit events of `account_id`, oldest first: `(action, detail,
    /// created_at)`. The account's own history of what was done to it, and
    /// how (`via` in the detail: `session` or `api_key:<id>`).
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn audit_events(&self, account_id: u32) -> Result<Vec<(String, String, u64)>, DbError> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT action, detail, created_at FROM audit_log
             WHERE account_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![i64::from(account_id)], |row| {
            let at: i64 = row.get(2)?;
            Ok((row.get(0)?, row.get(1)?, u64::try_from(at).unwrap_or(0)))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Records an audit event (never pass raw secrets in `detail`).
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn record_audit(
        &self,
        user_id: Option<&str>,
        account_id: Option<u32>,
        action: &str,
        detail: &str,
        now: u64,
    ) -> Result<(), DbError> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "INSERT INTO audit_log (user_id, account_id, action, detail, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                user_id,
                account_id.map(i64::from),
                action,
                detail,
                to_i64(now)?,
            ],
        )?;
        Ok(())
    }
}

fn to_i64(v: u64) -> Result<i64, DbError> {
    i64::try_from(v).map_err(|_| DbError::InvalidData("timestamp"))
}

const fn role_to_str(role: AccountRole) -> &'static str {
    match role {
        AccountRole::Retail => "retail",
        AccountRole::MarketMaker => "market_maker",
        AccountRole::Admin => "admin",
    }
}

fn str_to_role(s: &str) -> Result<AccountRole, DbError> {
    match s {
        "retail" => Ok(AccountRole::Retail),
        "market_maker" => Ok(AccountRole::MarketMaker),
        "admin" => Ok(AccountRole::Admin),
        _ => Err(DbError::InvalidData("role")),
    }
}

/// Scopes as stored: their names, comma separated.
fn scopes_to_str(scopes: &[KeyScope]) -> String {
    scopes
        .iter()
        .map(|s| s.name())
        .collect::<Vec<_>>()
        .join(",")
}

/// Stored scopes; an unknown name is refused, an empty list is `trade`.
fn str_to_scopes(s: &str) -> Result<Vec<KeyScope>, DbError> {
    let mut out = Vec::new();
    for name in s.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        out.push(KeyScope::parse(name).ok_or(DbError::InvalidData("api_keys.scopes"))?);
    }
    out.sort_unstable();
    out.dedup();
    if out.is_empty() {
        out = default_scopes();
    }
    Ok(out)
}

fn row_to_api_key(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApiKeyRecord> {
    let role_s: String = row.get(4)?;
    let role = str_to_role(&role_s).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let exp_i: i64 = row.get(5)?;
    let rev_i: Option<i64> = row.get(6)?;
    let created_i: i64 = row.get(7)?;
    let scopes_s: String = row.get(9)?;
    Ok(ApiKeyRecord {
        id: row.get(0)?,
        user_id: row.get(1)?,
        label: row.get(2)?,
        prefix: row.get(3)?,
        suffix: row.get(8)?,
        role,
        scopes: str_to_scopes(&scopes_s).map_err(|_| rusqlite::Error::InvalidQuery)?,
        expires_at: u64::try_from(exp_i).unwrap_or(0),
        revoked_at: rev_i.and_then(|v| u64::try_from(v).ok()),
        created_at: u64::try_from(created_i).unwrap_or(0),
    })
}

fn row_to_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<UserRecord> {
    row_to_user_offset(row, 0)
}

fn row_to_user_offset(row: &rusqlite::Row<'_>, off: usize) -> rusqlite::Result<UserRecord> {
    let acc_i: i64 = row.get(off + 1)?;
    let kind_s: String = row.get(off + 2)?;
    let role_s: String = row.get(off + 6)?;
    let cod_i: i64 = row.get(off + 7)?;
    let admin_i: i64 = row.get(off + 10)?;
    let last_seen_i: i64 = row.get(off + 11)?;
    let exp_i: Option<i64> = row.get(off + 12)?;
    let created_i: i64 = row.get(off + 13)?;
    Ok(UserRecord {
        id: row.get(off)?,
        account_id: u32::try_from(acc_i).map_err(|_| rusqlite::Error::InvalidQuery)?,
        kind: UserKind::parse(&kind_s).map_err(|_| rusqlite::Error::InvalidQuery)?,
        google_sub: row.get(off + 3)?,
        email: row.get(off + 4)?,
        display_name: row.get(off + 5)?,
        role: str_to_role(&role_s).map_err(|_| rusqlite::Error::InvalidQuery)?,
        cancel_on_disconnect: cod_i != 0,
        preferred_cash: row.get(off + 8)?,
        preferred_base: row.get(off + 9)?,
        is_admin: admin_i != 0,
        last_seen_at: u64::try_from(last_seen_i).unwrap_or(0),
        expires_at: exp_i.and_then(|v| u64::try_from(v).ok()),
        created_at: u64::try_from(created_i).unwrap_or(0),
    })
}

/// Generates a 256-bit cryptographically random lowercase hex token.
#[must_use]
pub fn random_hex_token() -> String {
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let mut out = String::with_capacity(64);
    for byte in a.as_bytes().iter().chain(b.as_bytes().iter()) {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_ids_are_monotonic_and_never_reused_after_guest_deletion() {
        let db = AuthDb::open_in_memory().expect("in-memory db");
        let g1 = db.create_guest(1_000).expect("guest 1");
        assert_eq!(g1.account_id, FIRST_PUBLIC_ACCOUNT_ID);
        let tok = db
            .create_session(&g1.id, GUEST_TTL_SECS, 1_000)
            .expect("sess");
        let revoked = db.logout_session(&tok, 1_010).expect("logout");
        assert_eq!(revoked, Some(g1.account_id));

        let g2 = db.create_guest(1_020).expect("guest 2");
        assert_eq!(g2.account_id, FIRST_PUBLIC_ACCOUNT_ID + 1);
    }

    #[test]
    fn guest_sliding_expiry_and_reaper() {
        let db = AuthDb::open_in_memory().expect("in-memory db");
        let g = db.create_guest(1_000).expect("guest");
        let tok = db
            .create_session(&g.id, GUEST_TTL_SECS, 1_000)
            .expect("sess");

        let resolved = db
            .resolve_session(&tok, 2_000)
            .expect("resolve")
            .expect("active");
        assert_eq!(resolved.expires_at, Some(2_000 + GUEST_TTL_SECS));

        assert!(
            db.reap_expired_guests(2_000 + GUEST_TTL_SECS - 1)
                .expect("reap")
                .is_empty()
        );
        let reaped = db
            .reap_expired_guests(2_000 + GUEST_TTL_SECS)
            .expect("reap");
        assert_eq!(reaped, vec![g.account_id]);
        assert!(
            db.resolve_session(&tok, 2_000 + GUEST_TTL_SECS + 1)
                .expect("after")
                .is_none()
        );
    }

    #[test]
    fn api_key_suffix_round_trips_and_an_old_table_gains_the_column() {
        let db = AuthDb::open_in_memory().expect("in-memory db");
        let g = db.create_guest(1_000).expect("guest");
        let key = ApiKeyRecord {
            id: "k1".to_owned(),
            user_id: g.id.clone(),
            label: "bot".to_owned(),
            prefix: "eyJzdWIiOiJm".to_owned(),
            suffix: "Wx9z".to_owned(),
            role: AccountRole::Retail,
            scopes: vec![KeyScope::Trade, KeyScope::Account],
            expires_at: 9_000,
            revoked_at: None,
            created_at: 1_500,
        };
        db.insert_api_key(&key).expect("insert");
        assert_eq!(db.list_api_keys(&g.id).expect("list"), vec![key.clone()]);
        assert_eq!(db.get_api_key("k1").expect("get"), Some(key));
        assert_eq!(db.get_api_key("nope").expect("get"), None);
        assert_eq!(
            db.get_user(&g.id).expect("user").map(|u| u.account_id),
            Some(g.account_id)
        );

        // A table from before the suffix: opening it adds the column, and
        // the keys already there list with an empty suffix.
        let conn = Connection::open_in_memory().expect("conn");
        conn.execute_batch(
            "CREATE TABLE api_keys (
                 id TEXT PRIMARY KEY,
                 user_id TEXT NOT NULL,
                 label TEXT NOT NULL,
                 prefix TEXT NOT NULL,
                 role TEXT NOT NULL,
                 expires_at INTEGER NOT NULL,
                 revoked_at INTEGER,
                 created_at INTEGER NOT NULL
             );
             INSERT INTO api_keys VALUES ('old', 'u', 'legacy', 'eyJ', 'retail', 9000, NULL, 10);",
        )
        .expect("old schema");
        let db = AuthDb::init(conn).expect("migrated");
        let listed = db.list_api_keys("u").expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].label, "legacy");
        assert_eq!(listed[0].suffix, "");
        // Issue #25: a key minted before scopes is `trade` only.
        assert_eq!(listed[0].scopes, vec![KeyScope::Trade]);
    }

    #[test]
    fn google_user_upsert_preserves_account_id() {
        let db = AuthDb::open_in_memory().expect("in-memory db");
        let (u1, created1) = db
            .upsert_google_user("sub-1", "alice.test", Some("Alice"), false, 100)
            .expect("u1");
        assert!(created1);
        let (u2, created2) = db
            .upsert_google_user("sub-1", "alice.test", Some("Alice B"), true, 200)
            .expect("u2");
        assert!(!created2);
        assert_eq!(u1.account_id, u2.account_id);
        assert!(u2.is_admin);
    }
}
