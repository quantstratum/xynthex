//! The store's tables (`docs/design/history-store.md` section 3.1).

use crate::HistoryError;
use rusqlite::{Connection, OptionalExtension, params};

/// Raised when a table changes meaning. 2: segments (`seg` in every
/// time keyed table and in `instruments`' key). A file of version 1 is
/// refused before any write; a rebuild into a new file replaces it.
pub const VERSION: u32 = 2;

/// The `cut` of the current segment: past any instant a row holds, with
/// room for a bucket's width added to `t` in a read.
pub const OPEN_CUT: u64 = 4_000_000_000_000_000_000;

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS instruments(
  symbol TEXT NOT NULL, kind TEXT NOT NULL, underlying TEXT NOT NULL,
  quote TEXT NOT NULL, expiry INTEGER NOT NULL, strike TEXT,
  put_call TEXT NOT NULL, tick TEXT NOT NULL, lot TEXT NOT NULL,
  contract_size TEXT NOT NULL, settlement TEXT NOT NULL,
  min_qty INTEGER NOT NULL, max_qty INTEGER NOT NULL,
  fee_schedule INTEGER NOT NULL, listing_time INTEGER NOT NULL,
  settlement_window INTEGER, listed_t INTEGER NOT NULL,
  status TEXT NOT NULL, status_t INTEGER NOT NULL, last_id INTEGER NOT NULL,
  seg INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (symbol, seg)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS bars(
  symbol TEXT NOT NULL, tf INTEGER NOT NULL, t INTEGER NOT NULL,
  open INTEGER NOT NULL, high INTEGER NOT NULL, low INTEGER NOT NULL,
  close INTEGER NOT NULL, volume INTEGER NOT NULL, pq TEXT NOT NULL,
  trades INTEGER NOT NULL, seg INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (symbol, tf, t, seg)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS index_bars(
  tf INTEGER NOT NULL, t INTEGER NOT NULL, open TEXT NOT NULL,
  high TEXT NOT NULL, low TEXT NOT NULL, close TEXT NOT NULL,
  seg INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (tf, t, seg)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS funding(
  symbol TEXT NOT NULL, t INTEGER NOT NULL, rate TEXT NOT NULL,
  premium TEXT NOT NULL, interest TEXT NOT NULL, mark TEXT NOT NULL,
  seg INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (symbol, t, seg)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS settlements(
  expiry INTEGER NOT NULL, t INTEGER NOT NULL, price TEXT NOT NULL,
  seg INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (expiry, seg)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS gaps(
  t_from INTEGER NOT NULL, t_to INTEGER NOT NULL, reason TEXT NOT NULL,
  releases INTEGER NOT NULL, seg INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS segments(
  seg INTEGER PRIMARY KEY, start_t INTEGER NOT NULL, cut INTEGER NOT NULL,
  end_t INTEGER NOT NULL);
INSERT OR IGNORE INTO segments(seg, start_t, cut, end_t)
  VALUES (0, 0, 4000000000000000000, 0);
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

/// The file's schema version, read before anything is written: `None`
/// for a file without the store's tables (a new one).
///
/// # Errors
///
/// The file cannot be read (it may not be a database).
pub fn version(conn: &Connection) -> Result<Option<String>, HistoryError> {
    let has_meta: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')",
        [],
        |r| r.get(0),
    )?;
    if !has_meta {
        return Ok(None);
    }
    get(conn, "version")
}

/// Refuses a file of another schema version, before any write: a file
/// of a later version is never changed (no tables added, no journal mode
/// set).
///
/// # Errors
///
/// [`HistoryError::Schema`] for another version; a read error.
pub fn check_version(conn: &Connection) -> Result<(), HistoryError> {
    match version(conn)? {
        Some(found) if found != VERSION.to_string() => Err(HistoryError::Schema {
            found,
            expected: VERSION,
        }),
        _ => Ok(()),
    }
}

/// Sets the connection up for writing and creates the tables of a file
/// [`check_version`] accepted.
///
/// # Errors
///
/// A write the file refused.
pub fn create(conn: &Connection) -> Result<(), HistoryError> {
    check_version(conn)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.execute_batch(TABLES)?;
    crate::account::add_position_side(conn)?;
    conn.execute_batch(crate::account::TABLES)?;
    if version(conn)?.is_none() {
        conn.execute(
            "INSERT INTO meta(key, value) VALUES ('version', ?1)",
            params![VERSION.to_string()],
        )?;
    }
    Ok(())
}

/// A `meta` value.
pub fn get(conn: &Connection, key: &str) -> Result<Option<String>, HistoryError> {
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()?)
}

/// Sets a `meta` value.
pub fn set(conn: &Connection, key: &str, value: &str) -> Result<(), HistoryError> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}
