//! The administrators of the panel (ADR 0033): their accounts, their
//! sessions and the audit log, in the same database as the trading
//! accounts and apart from them.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;
use uuid::Uuid;

use crate::admin_changes::RosterChange;
use crate::db::{AuthDb, DbError, random_hex_token, to_i64};

/// How long an administrator's session lasts at most (12 hours).
pub const ADMIN_SESSION_TTL_SECS: u64 = 12 * 60 * 60;

/// How long it lasts without a request (30 minutes).
pub const ADMIN_IDLE_SECS: u64 = 30 * 60;

/// The tables. The audit log only grows: its triggers refuse a change or a
/// removal of an entry.
pub(crate) const SCHEMA: &str = "
     CREATE TABLE IF NOT EXISTS admins (
         id TEXT PRIMARY KEY,
         username TEXT UNIQUE NOT NULL COLLATE NOCASE,
         password_salt BLOB NOT NULL,
         password_hash BLOB NOT NULL,
         password_m_kib INTEGER NOT NULL,
         password_passes INTEGER NOT NULL,
         must_change INTEGER NOT NULL,
         disabled INTEGER NOT NULL DEFAULT 0,
         last_sign_in_at INTEGER,
         created_at INTEGER NOT NULL
     );
     CREATE TABLE IF NOT EXISTS admin_sessions (
         id TEXT PRIMARY KEY,
         admin_id TEXT NOT NULL REFERENCES admins(id) ON DELETE CASCADE,
         session_hash BLOB UNIQUE NOT NULL,
         created_at INTEGER NOT NULL,
         last_seen_at INTEGER NOT NULL
     );
     CREATE INDEX IF NOT EXISTS idx_admin_sessions_admin ON admin_sessions(admin_id);
     CREATE TABLE IF NOT EXISTS admin_audit (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         at INTEGER NOT NULL,
         by TEXT NOT NULL,
         area TEXT NOT NULL,
         action TEXT NOT NULL,
         target TEXT NOT NULL,
         before TEXT NOT NULL,
         after TEXT NOT NULL,
         result TEXT NOT NULL
     );
     CREATE TRIGGER IF NOT EXISTS admin_audit_keeps_entries
         BEFORE UPDATE ON admin_audit
         BEGIN SELECT RAISE(ABORT, 'the audit log only grows'); END;
     CREATE TRIGGER IF NOT EXISTS admin_audit_keeps_all
         BEFORE DELETE ON admin_audit
         BEGIN SELECT RAISE(ABORT, 'the audit log only grows'); END;";

/// A password as stored: an Argon2id hash, its salt and its cost.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredPassword {
    /// The salt.
    pub salt: [u8; 16],
    /// The hash.
    pub hash: [u8; 32],
    /// Memory, in KiB.
    pub m_kib: u32,
    /// Passes over the memory.
    pub passes: u32,
}

impl std::fmt::Debug for StoredPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredPassword").finish_non_exhaustive()
    }
}

/// An administrator, without the password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminRecord {
    /// Internal UUID.
    pub id: String,
    /// Unique, without regard to case.
    pub username: String,
    /// The password is a temporary one: nothing works until it is changed.
    pub must_change_password: bool,
    /// Cannot sign in.
    pub disabled: bool,
    /// Last sign in, UNIX seconds.
    pub last_sign_in_at: Option<u64>,
    /// Creation, UNIX seconds.
    pub created_at: u64,
    /// Sessions open now.
    pub sessions: u32,
}

/// An open session and whose it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminSession {
    /// The administrator.
    pub admin: AdminRecord,
    /// When it ends whatever happens, UNIX seconds.
    pub expires_at: u64,
}

/// One entry of the audit log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditEntry {
    /// Grows with time.
    pub id: i64,
    /// UNIX seconds.
    pub at: u64,
    /// The username of who did it, or `unknown`.
    pub by: String,
    /// `sign_in` or `administrators`.
    pub area: String,
    /// What was done.
    pub action: String,
    /// To whom or what; may be empty.
    pub target: String,
    /// The state before; may be empty.
    pub before: String,
    /// The state after; may be empty.
    pub after: String,
    /// `ok`, `refused` or `limited`; `requested` for a change nobody
    /// recorded an answer to.
    pub result: String,
    /// Why it was refused; empty when nothing says so.
    pub reason: String,
    /// What a change of the actors changes; none of another change, nor of
    /// one written before this was kept, whose `target` says it.
    pub changes: Option<RosterChange>,
}

/// An entry to write.
#[derive(Debug, Clone, Copy)]
pub struct NewAudit<'a> {
    /// See [`AuditEntry::by`].
    pub by: &'a str,
    /// See [`AuditEntry::area`].
    pub area: &'a str,
    /// See [`AuditEntry::action`].
    pub action: &'a str,
    /// See [`AuditEntry::target`].
    pub target: &'a str,
    /// See [`AuditEntry::before`].
    pub before: &'a str,
    /// See [`AuditEntry::after`].
    pub after: &'a str,
    /// See [`AuditEntry::result`].
    pub result: &'a str,
}

/// The columns the audit log got after its first version, added when they
/// are missing: the entry of the request an answer belongs to, why a change
/// was refused, and what one of the actors changes (JSON, kept with the
/// request only).
pub(crate) const AUDIT_COLUMNS: [(&str, &str); 3] = [
    ("request", "INTEGER"),
    ("reason", "TEXT NOT NULL DEFAULT ''"),
    ("changes", "TEXT"),
];

/// After [`AUDIT_COLUMNS`]: finds the answer to a request.
pub(crate) const AUDIT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS idx_admin_audit_request ON admin_audit(request)
         WHERE request IS NOT NULL;";

/// Whether an entry is a request whose answer is in the log too: the answer
/// says the same and how it ended, so only that one is shown. An answer of
/// before the `request` column is the next entry that says the same.
const ANSWERED: &str = "(e.result = 'requested' AND (
         EXISTS (SELECT 1 FROM admin_audit a WHERE a.request = e.id)
         OR (SELECT a.request IS NULL AND a.result <> 'requested' FROM admin_audit a
             WHERE a.id > e.id AND a.by = e.by AND a.area = e.area AND a.action = e.action
                 AND a.target = e.target AND a.before = e.before
             ORDER BY a.id LIMIT 1)
         IS 1))";

/// Which entries of the audit log to read.
#[derive(Debug, Clone, Default)]
pub struct AuditFilter {
    /// Only this area.
    pub area: Option<String>,
    /// Only by this username.
    pub by: Option<String>,
    /// Only from this instant on, UNIX seconds.
    pub since: Option<u64>,
    /// Only entries older than this id.
    pub before: Option<i64>,
}

/// What an administrator asked about another one, and did not get.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminRefusal {
    /// No administrator has that id.
    Unknown,
    /// It would leave no enabled administrator.
    LastEnabled,
}

const ADMIN_COLUMNS: &str = "a.id, a.username, a.must_change, a.disabled, a.last_sign_in_at,
     a.created_at, (SELECT COUNT(*) FROM admin_sessions s WHERE s.admin_id = a.id
         AND s.created_at > ?1 AND s.last_seen_at > ?2)";

/// The oldest creation and the oldest last request of a live session.
fn live_since(now: u64) -> Result<(i64, i64), DbError> {
    Ok((
        to_i64(now.saturating_sub(ADMIN_SESSION_TTL_SECS))?,
        to_i64(now.saturating_sub(ADMIN_IDLE_SECS))?,
    ))
}

fn secs(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn row_to_admin(row: &rusqlite::Row<'_>) -> rusqlite::Result<AdminRecord> {
    Ok(AdminRecord {
        id: row.get(0)?,
        username: row.get(1)?,
        must_change_password: row.get(2)?,
        disabled: row.get(3)?,
        last_sign_in_at: row.get::<_, Option<i64>>(4)?.map(secs),
        created_at: secs(row.get(5)?),
        sessions: row.get(6)?,
    })
}

fn admin_by_id(conn: &Connection, id: &str, now: u64) -> Result<Option<AdminRecord>, DbError> {
    let (created, seen) = live_since(now)?;
    Ok(conn
        .query_row(
            &format!("SELECT {ADMIN_COLUMNS} FROM admins a WHERE a.id = ?3"),
            params![created, seen, id],
            row_to_admin,
        )
        .optional()?)
}

fn write_audit(conn: &Connection, e: &NewAudit<'_>, now: u64) -> Result<i64, DbError> {
    write_answer(conn, e, None, "", None, now)
}

/// As [`write_audit`], the answer to the entry `request` and why it was
/// refused; or a request with what it changes.
fn write_answer(
    conn: &Connection,
    e: &NewAudit<'_>,
    request: Option<i64>,
    reason: &str,
    changes: Option<&str>,
    now: u64,
) -> Result<i64, DbError> {
    conn.execute(
        "INSERT INTO admin_audit
             (at, by, area, action, target, before, after, result, request, reason, changes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            to_i64(now)?,
            e.by,
            e.area,
            e.action,
            e.target,
            e.before,
            e.after,
            e.result,
            request,
            reason,
            changes
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

fn open_session(tx: &Transaction<'_>, admin_id: &str, now: u64) -> Result<String, DbError> {
    let token = random_hex_token();
    let now_i = to_i64(now)?;
    tx.execute(
        "INSERT INTO admin_sessions (id, admin_id, session_hash, created_at, last_seen_at)
         VALUES (?1, ?2, ?3, ?4, ?4)",
        params![
            Uuid::new_v4().to_string(),
            admin_id,
            blake3::hash(token.as_bytes()).as_bytes().as_slice(),
            now_i
        ],
    )?;
    Ok(token)
}

fn set_password(
    tx: &Transaction<'_>,
    id: &str,
    password: &StoredPassword,
    must_change: bool,
) -> Result<(), DbError> {
    tx.execute(
        "UPDATE admins SET password_salt = ?1, password_hash = ?2, password_m_kib = ?3,
             password_passes = ?4, must_change = ?5 WHERE id = ?6",
        params![
            password.salt.as_slice(),
            password.hash.as_slice(),
            password.m_kib,
            password.passes,
            must_change,
            id
        ],
    )?;
    Ok(())
}

fn insert_admin(
    tx: &Transaction<'_>,
    username: &str,
    password: &StoredPassword,
    now: u64,
) -> Result<String, DbError> {
    let id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO admins (id, username, password_salt, password_hash, password_m_kib,
             password_passes, must_change, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)",
        params![
            id,
            username,
            password.salt.as_slice(),
            password.hash.as_slice(),
            password.m_kib,
            password.passes,
            to_i64(now)?
        ],
    )?;
    Ok(id)
}

fn end_sessions(conn: &Connection, admin_id: &str) -> Result<usize, DbError> {
    Ok(conn.execute(
        "DELETE FROM admin_sessions WHERE admin_id = ?1",
        params![admin_id],
    )?)
}

const fn state_text(disabled: bool) -> &'static str {
    if disabled { "disabled" } else { "enabled" }
}

fn sessions_text(n: usize) -> String {
    format!("{n} session{}", if n == 1 { "" } else { "s" })
}

impl AuthDb {
    /// How many administrators there are, enabled or not.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_count(&self) -> Result<u32, DbError> {
        Ok(self
            .conn()
            .query_row("SELECT COUNT(*) FROM admins", [], |r| r.get(0))?)
    }

    /// Every administrator, by username.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_list(&self, now: u64) -> Result<Vec<AdminRecord>, DbError> {
        let (created, seen) = live_since(now)?;
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ADMIN_COLUMNS} FROM admins a ORDER BY a.username"
        ))?;
        let rows = stmt.query_map(params![created, seen], row_to_admin)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Creates an administrator with a temporary password; `None` when the
    /// username is taken.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_create(
        &self,
        username: &str,
        password: &StoredPassword,
        by: &str,
        now: u64,
    ) -> Result<Option<AdminRecord>, DbError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let taken: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM admins WHERE username = ?1)",
            params![username],
            |r| r.get(0),
        )?;
        if taken {
            return Ok(None);
        }
        let id = insert_admin(&tx, username, password, now)?;
        write_audit(
            &tx,
            &NewAudit {
                by,
                area: "administrators",
                action: "Add",
                target: username,
                before: "",
                after: "enabled, temporary password",
                result: "ok",
            },
            now,
        )?;
        let made = admin_by_id(&tx, &id, now)?;
        tx.commit()?;
        Ok(made)
    }

    /// Gives `username` this temporary password, enabled and without
    /// sessions, and creates it when it is not there: the way back in when
    /// nobody can sign in. `true` when it was created.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_recover(
        &self,
        username: &str,
        password: &StoredPassword,
        now: u64,
    ) -> Result<bool, DbError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let id: Option<String> = tx
            .query_row(
                "SELECT id FROM admins WHERE username = ?1",
                params![username],
                |r| r.get(0),
            )
            .optional()?;
        let created = id.is_none();
        if let Some(id) = id {
            set_password(&tx, &id, password, true)?;
            tx.execute("UPDATE admins SET disabled = 0 WHERE id = ?1", params![id])?;
            end_sessions(&tx, &id)?;
        } else {
            insert_admin(&tx, username, password, now)?;
        }
        write_audit(
            &tx,
            &NewAudit {
                by: crate::admin::DEPLOYMENT,
                area: "administrators",
                action: "Recover",
                target: username,
                before: "",
                after: "enabled, temporary password",
                result: "ok",
            },
            now,
        )?;
        tx.commit()?;
        Ok(created)
    }

    /// The username of the administrator `username` names, as it was
    /// created, and whether it is disabled.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_known(&self, username: &str) -> Result<Option<(String, bool)>, DbError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT username, disabled FROM admins WHERE username = ?1",
                params![username],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// The id and the password of the enabled administrator `username`.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_password(
        &self,
        username: &str,
    ) -> Result<Option<(String, StoredPassword)>, DbError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, password_salt, password_hash, password_m_kib, password_passes
                 FROM admins WHERE username = ?1 AND disabled = 0",
                params![username],
                |r| {
                    Ok((
                        r.get(0)?,
                        StoredPassword {
                            salt: r.get(1)?,
                            hash: r.get(2)?,
                            m_kib: r.get(3)?,
                            passes: r.get(4)?,
                        },
                    ))
                },
            )
            .optional()?)
    }

    /// Opens a session for the administrator `id`, whose password was just
    /// checked against `checked`. `None` when it was disabled or its
    /// password changed meanwhile.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_sign_in(
        &self,
        id: &str,
        checked: &StoredPassword,
        now: u64,
    ) -> Result<Option<(String, AdminRecord)>, DbError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let updated = tx.execute(
            "UPDATE admins SET last_sign_in_at = ?1
             WHERE id = ?2 AND disabled = 0 AND password_hash = ?3",
            params![to_i64(now)?, id, checked.hash.as_slice()],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        let token = open_session(&tx, id, now)?;
        let Some(admin) = admin_by_id(&tx, id, now)? else {
            return Ok(None);
        };
        write_audit(
            &tx,
            &NewAudit {
                by: &admin.username,
                area: "sign_in",
                action: "Sign in",
                target: "",
                before: "",
                after: "session of 12 h at most",
                result: "ok",
            },
            now,
        )?;
        tx.commit()?;
        Ok(Some((token, admin)))
    }

    /// The live session `token` names. With `touch` the request counts as
    /// activity and moves the idle limit on.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_session(
        &self,
        token: &str,
        touch: bool,
        now: u64,
    ) -> Result<Option<AdminSession>, DbError> {
        let hash = blake3::hash(token.as_bytes());
        let (created, seen) = live_since(now)?;
        let conn = self.conn();
        let found: Option<(String, i64)> = conn
            .query_row(
                "SELECT s.admin_id, s.created_at FROM admin_sessions s
                 JOIN admins a ON a.id = s.admin_id
                 WHERE s.session_hash = ?1 AND s.created_at > ?2 AND s.last_seen_at > ?3
                   AND a.disabled = 0",
                params![hash.as_bytes().as_slice(), created, seen],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((admin_id, opened)) = found else {
            return Ok(None);
        };
        if touch {
            conn.execute(
                "UPDATE admin_sessions SET last_seen_at = ?1 WHERE session_hash = ?2",
                params![to_i64(now)?, hash.as_bytes().as_slice()],
            )?;
        }
        Ok(
            admin_by_id(&conn, &admin_id, now)?.map(|admin| AdminSession {
                admin,
                expires_at: secs(opened).saturating_add(ADMIN_SESSION_TTL_SECS),
            }),
        )
    }

    /// Ends the session `token` names.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_sign_out(&self, token: &str, now: u64) -> Result<(), DbError> {
        let hash = blake3::hash(token.as_bytes());
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let who: Option<String> = tx
            .query_row(
                "SELECT a.username FROM admin_sessions s JOIN admins a ON a.id = s.admin_id
                 WHERE s.session_hash = ?1",
                params![hash.as_bytes().as_slice()],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(by) = who {
            tx.execute(
                "DELETE FROM admin_sessions WHERE session_hash = ?1",
                params![hash.as_bytes().as_slice()],
            )?;
            write_audit(
                &tx,
                &NewAudit {
                    by: &by,
                    area: "sign_in",
                    action: "Sign out",
                    target: "",
                    before: "",
                    after: "",
                    result: "ok",
                },
                now,
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Sets the password an administrator chose, ends every session of
    /// theirs and opens a new one, whose token it returns.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_change_password(
        &self,
        admin: &AdminRecord,
        password: &StoredPassword,
        now: u64,
    ) -> Result<String, DbError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        set_password(&tx, &admin.id, password, false)?;
        end_sessions(&tx, &admin.id)?;
        let token = open_session(&tx, &admin.id, now)?;
        write_audit(
            &tx,
            &NewAudit {
                by: &admin.username,
                area: "administrators",
                action: "Change password",
                target: &admin.username,
                before: if admin.must_change_password {
                    "temporary password"
                } else {
                    ""
                },
                after: "own password, other sessions closed",
                result: "ok",
            },
            now,
        )?;
        tx.commit()?;
        Ok(token)
    }

    /// Gives the administrator `id` a temporary password and ends their
    /// sessions.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_reset_password(
        &self,
        id: &str,
        password: &StoredPassword,
        by: &str,
        now: u64,
    ) -> Result<Result<AdminRecord, AdminRefusal>, DbError> {
        self.admin_edit(id, by, "Reset password", now, |tx, _| {
            set_password(tx, id, password, true)?;
            let n = end_sessions(tx, id)?;
            Ok(Ok((
                sessions_text(n),
                "temporary password, 0 sessions".to_owned(),
            )))
        })
    }

    /// Disables or enables the administrator `id`; disabling ends their
    /// sessions, and never leaves none enabled.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_set_disabled(
        &self,
        id: &str,
        disabled: bool,
        by: &str,
        now: u64,
    ) -> Result<Result<AdminRecord, AdminRefusal>, DbError> {
        let action = if disabled { "Disable" } else { "Enable" };
        self.admin_edit(id, by, action, now, |tx, was| {
            tx.execute(
                "UPDATE admins SET disabled = ?1 WHERE id = ?2",
                params![disabled, id],
            )?;
            if disabled {
                let left: u32 =
                    tx.query_row("SELECT COUNT(*) FROM admins WHERE disabled = 0", [], |r| {
                        r.get(0)
                    })?;
                if left == 0 {
                    return Ok(Err(AdminRefusal::LastEnabled));
                }
                end_sessions(tx, id)?;
            }
            Ok(Ok((
                state_text(was.disabled).to_owned(),
                state_text(disabled).to_owned(),
            )))
        })
    }

    /// Ends every session of the administrator `id`.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_close_sessions(
        &self,
        id: &str,
        by: &str,
        now: u64,
    ) -> Result<Result<AdminRecord, AdminRefusal>, DbError> {
        self.admin_edit(id, by, "Close sessions", now, |tx, _| {
            let n = end_sessions(tx, id)?;
            Ok(Ok((sessions_text(n), sessions_text(0))))
        })
    }

    /// One change of the administrator `id` and its audit entry, or
    /// neither. `change` returns the texts of before and after.
    fn admin_edit(
        &self,
        id: &str,
        by: &str,
        action: &str,
        now: u64,
        change: impl FnOnce(
            &Transaction<'_>,
            &AdminRecord,
        ) -> Result<Result<(String, String), AdminRefusal>, DbError>,
    ) -> Result<Result<AdminRecord, AdminRefusal>, DbError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(was) = admin_by_id(&tx, id, now)? else {
            return Ok(Err(AdminRefusal::Unknown));
        };
        let (before, after) = match change(&tx, &was)? {
            Ok(texts) => texts,
            // The transaction is dropped: nothing changed.
            Err(refusal) => return Ok(Err(refusal)),
        };
        write_audit(
            &tx,
            &NewAudit {
                by,
                area: "administrators",
                action,
                target: &was.username,
                before: &before,
                after: &after,
                result: "ok",
            },
            now,
        )?;
        let Some(is) = admin_by_id(&tx, id, now)? else {
            return Ok(Err(AdminRefusal::Unknown));
        };
        tx.commit()?;
        Ok(Ok(is))
    }

    /// Drops the sessions that ended by time.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_reap_sessions(&self, now: u64) -> Result<usize, DbError> {
        let (created, seen) = live_since(now)?;
        Ok(self.conn().execute(
            "DELETE FROM admin_sessions WHERE created_at <= ?1 OR last_seen_at <= ?2",
            params![created, seen],
        )?)
    }

    /// Writes one entry of the audit log and returns its id.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_audit(&self, entry: &NewAudit<'_>, now: u64) -> Result<i64, DbError> {
        write_audit(&self.conn(), entry, now)
    }

    /// Writes the request of a change of the actors, with what it changes,
    /// and returns its id. Its answer does not repeat it.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_audit_actors(
        &self,
        entry: &NewAudit<'_>,
        change: &RosterChange,
        now: u64,
    ) -> Result<i64, DbError> {
        // Names and texts only: it always writes.
        let text = serde_json::to_string(change).ok();
        write_answer(&self.conn(), entry, None, "", text.as_deref(), now)
    }

    /// Writes how something ended: the answer to the entry `request`, if it
    /// had one, and why it was refused (empty when it was not).
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_audit_answer(
        &self,
        entry: &NewAudit<'_>,
        request: Option<i64>,
        reason: &str,
        now: u64,
    ) -> Result<(), DbError> {
        write_answer(&self.conn(), entry, request, reason, None, now).map(|_| ())
    }

    /// The newest `limit` entries `filter` lets through, newest first, and
    /// how many it lets through in all (whatever `filter.before`). A request
    /// whose answer is there is left out, of the count too.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on database failure.
    pub fn admin_audit_page(
        &self,
        filter: &AuditFilter,
        limit: u32,
    ) -> Result<(Vec<AuditEntry>, u64), DbError> {
        const WHERE: &str = "(?1 IS NULL OR e.area = ?1)
             AND (?2 IS NULL OR e.by = ?2 COLLATE NOCASE) AND e.at >= ?3";
        let since = to_i64(filter.since.unwrap_or(0))?;
        let conn = self.conn();
        let total: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM admin_audit e WHERE {WHERE} AND NOT {ANSWERED}"),
            params![filter.area, filter.by, since],
            |r| r.get(0),
        )?;
        let mut stmt = conn.prepare(&format!(
            "SELECT e.id, e.at, e.by, e.area, e.action, e.target, e.before, e.after, e.result,
                 e.reason,
                 CASE WHEN e.request IS NULL THEN e.changes
                     ELSE (SELECT r.changes FROM admin_audit r WHERE r.id = e.request) END
             FROM admin_audit e WHERE {WHERE} AND NOT {ANSWERED} AND e.id < ?4
             ORDER BY e.id DESC LIMIT ?5"
        ))?;
        let rows = stmt.query_map(
            params![
                filter.area,
                filter.by,
                since,
                filter.before.unwrap_or(i64::MAX),
                limit
            ],
            |r| {
                Ok(AuditEntry {
                    id: r.get(0)?,
                    at: secs(r.get(1)?),
                    by: r.get(2)?,
                    area: r.get(3)?,
                    action: r.get(4)?,
                    target: r.get(5)?,
                    before: r.get(6)?,
                    after: r.get(7)?,
                    result: r.get(8)?,
                    reason: r.get(9)?,
                    changes: r
                        .get::<_, Option<String>>(10)?
                        .and_then(|text| serde_json::from_str(&text).ok()),
                })
            },
        )?;
        Ok((rows.collect::<Result<_, _>>()?, secs(total)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn password(n: u8) -> StoredPassword {
        StoredPassword {
            salt: [n; 16],
            hash: [n; 32],
            m_kib: 8,
            passes: 1,
        }
    }

    fn with_admin(name: &str) -> (AuthDb, AdminRecord) {
        let db = AuthDb::open_in_memory().expect("db");
        let a = db
            .admin_create(name, &password(1), "deployment", 1_000)
            .expect("create")
            .expect("made");
        (db, a)
    }

    #[test]
    fn a_session_ends_after_30_idle_minutes_and_after_12_hours() {
        let (db, a) = with_admin("ops");
        let open = |at| {
            db.admin_sign_in(&a.id, &password(1), at)
                .expect("sign in")
                .expect("open")
                .0
        };
        let idle = open(1_000);
        let live = |t: &str, touch, now| db.admin_session(t, touch, now).expect("read").is_some();
        assert!(live(&idle, false, 1_000 + ADMIN_IDLE_SECS - 1));
        assert!(!live(&idle, false, 1_000 + ADMIN_IDLE_SECS));

        let busy = open(10_000);
        let end = 10_000 + ADMIN_SESSION_TTL_SECS;
        let mut now = 10_000;
        while now + 1_000 < end {
            now += 1_000;
            assert!(live(&busy, true, now), "{now}");
        }
        assert!(live(&busy, true, end - 1));
        assert!(!live(&busy, true, end), "12 hours, however busy");
        assert_eq!(db.admin_reap_sessions(end).expect("reap"), 2);
    }

    #[test]
    fn the_last_enabled_administrator_stays_and_nothing_is_written() {
        let (db, a) = with_admin("ops");
        let b = db
            .admin_create("night", &password(2), "ops", 1_000)
            .expect("create")
            .expect("made");
        assert!(
            db.admin_create("NIGHT", &password(2), "ops", 1_000)
                .expect("create")
                .is_none(),
            "usernames differ by more than case"
        );
        let off = db
            .admin_set_disabled(&b.id, true, "ops", 1_001)
            .expect("disable");
        assert!(off.expect("disabled").disabled);
        let (log, total) = db
            .admin_audit_page(&AuditFilter::default(), 50)
            .expect("log");
        assert_eq!(total, 3);
        assert_eq!(
            (log[0].before.as_str(), log[0].after.as_str()),
            ("enabled", "disabled")
        );
        assert_eq!(
            db.admin_set_disabled(&a.id, true, "ops", 1_002)
                .expect("disable"),
            Err(AdminRefusal::LastEnabled)
        );
        assert!(!db.admin_list(1_002).expect("list")[1].disabled);
        assert_eq!(
            db.admin_audit_page(&AuditFilter::default(), 50)
                .expect("log")
                .1,
            3
        );
    }

    #[test]
    fn a_password_changed_during_the_check_opens_no_session() {
        let (db, a) = with_admin("ops");
        db.admin_reset_password(&a.id, &password(9), "ops", 1_001)
            .expect("reset")
            .expect("done");
        assert!(
            db.admin_sign_in(&a.id, &password(1), 1_002)
                .expect("sign in")
                .is_none()
        );
    }

    #[test]
    fn the_audit_log_only_grows() {
        let (db, _) = with_admin("ops");
        for sql in ["DELETE FROM admin_audit", "UPDATE admin_audit SET by = 'x'"] {
            let e = db.conn().execute(sql, []).expect_err("refused");
            assert!(e.to_string().contains("only grows"), "{e}");
        }
    }

    /// Of a request and its answer the log shows the answer, one line in the
    /// count too; a request without one stays, also in a log written before
    /// the two were linked.
    #[test]
    fn a_change_is_one_line_with_how_it_ended() {
        let (db, _) = with_admin("ops");
        let entry = |target: &'static str, result: &'static str| NewAudit {
            by: "ops",
            area: "run",
            action: "Stop run",
            target,
            before: "",
            after: "stopped",
            result,
        };
        let write = |target, result| {
            db.admin_audit(&entry(target, result), 2_000)
                .expect("write")
        };
        // As before the column: next to each other, with nothing that links them.
        write("old", "requested");
        write("old", "ok");
        write("cut", "requested");
        write("cut", "requested");
        write("cut", "no live run");
        // As now.
        let first = write("new", "requested");
        let second = write("new", "requested");
        db.admin_audit_answer(&entry("new", "refused"), Some(first), "busy", 2_001)
            .expect("answer");
        write("dead", "requested");
        let filter = AuditFilter {
            area: Some("run".to_owned()),
            ..AuditFilter::default()
        };
        let (log, total) = db.admin_audit_page(&filter, 50).expect("log");
        let said: Vec<_> = log
            .iter()
            .map(|e| (e.target.as_str(), e.result.as_str(), e.reason.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                ("dead", "requested", ""),
                ("new", "refused", "busy"),
                ("new", "requested", ""),
                ("cut", "no live run", ""),
                ("cut", "requested", ""),
                ("old", "ok", ""),
            ]
        );
        assert_eq!(log[2].id, second);
        assert_eq!(total, 6);
        // The pages go through the same ones.
        let (mut before, mut seen) = (None, Vec::new());
        loop {
            let page = AuditFilter {
                before,
                ..filter.clone()
            };
            let (rows, all) = db.admin_audit_page(&page, 2).expect("page");
            assert_eq!(all, 6);
            let Some(last) = rows.last() else { break };
            before = Some(last.id);
            seen.extend(rows);
        }
        assert_eq!(seen, log);
        // Nothing was taken out of the table.
        let kept: u32 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM admin_audit WHERE area = 'run'",
                [],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(kept, 9);
    }

    /// What a change of the actors changes is kept once, with its request;
    /// both it and its answer have it.
    #[test]
    fn a_change_of_the_actors_keeps_what_it_changes() {
        let (db, _) = with_admin("ops");
        let actor = |size: u32| {
            [
                serde_json::json!({ "id": "a", "name": "first", "enabled": true,
                "actor": { "type": "maker", "size": size } }),
            ]
        };
        let change = RosterChange::between(&actor(1), &actor(2));
        let entry = |result| NewAudit {
            by: "ops",
            area: "actors",
            action: "Change actors",
            target: "first",
            before: "revision 1",
            after: "revision 2",
            result,
        };
        let request = db
            .admin_audit_actors(&entry("requested"), &change, 2_000)
            .expect("request");
        for (answered, result) in [(false, "requested"), (true, "ok")] {
            if answered {
                db.admin_audit_answer(&entry("ok"), Some(request), "", 2_001)
                    .expect("answer");
            }
            let (log, _) = db
                .admin_audit_page(&AuditFilter::default(), 1)
                .expect("log");
            assert_eq!(log[0].result, result);
            assert_eq!(log[0].changes.as_ref(), Some(&change));
        }
        let kept: u32 = db
            .conn()
            .query_row("SELECT COUNT(changes) FROM admin_audit", [], |r| r.get(0))
            .expect("count");
        assert_eq!(kept, 1);
    }

    /// A database of before the columns opens, keeps its log and writes on.
    #[test]
    fn an_audit_log_of_before_gets_its_columns() {
        let dir = std::env::temp_dir().join(format!("xyn-audit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("auth.db");
        {
            let old = Connection::open(&path).expect("open");
            old.execute_batch(SCHEMA).expect("schema");
            for result in ["requested", "ok"] {
                old.execute(
                    "INSERT INTO admin_audit (at, by, area, action, target, before, after, result)
                     VALUES (1, 'ops', 'run', 'Stop run', 'r-1', '', 'stopped', ?1)",
                    params![result],
                )
                .expect("entry");
            }
        }
        for _ in 0..2 {
            let db = AuthDb::open(&path).expect("open again");
            let (log, total) = db
                .admin_audit_page(&AuditFilter::default(), 50)
                .expect("log");
            assert_eq!((log.len(), total), (1, 1));
            assert_eq!((log[0].result.as_str(), log[0].reason.as_str()), ("ok", ""));
            assert_eq!((log[0].target.as_str(), &log[0].changes), ("r-1", &None));
        }
        std::fs::remove_dir_all(&dir).expect("clean");
    }

    #[test]
    fn recovery_enables_an_administrator_with_the_password_given() {
        let (db, a) = with_admin("ops");
        db.conn()
            .execute("UPDATE admins SET disabled = 1", [])
            .expect("disable");
        assert!(
            !db.admin_recover("ops", &password(3), 2_000)
                .expect("recover")
        );
        let (id, stored) = db.admin_password("ops").expect("read").expect("enabled");
        assert_eq!((id, stored), (a.id, password(3)));
        assert!(
            db.admin_recover("new", &password(4), 2_000)
                .expect("recover")
        );
        assert_eq!(db.admin_count().expect("count"), 2);
    }
}
