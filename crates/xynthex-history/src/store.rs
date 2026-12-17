//! The writer's side of the store: releases in, rows out
//! (`docs/design/history-store.md` sections 3 to 5 and 8).

use crate::fold::{Bar, IndexBar, LEVELS, NS, bucket, fold, fold_index};
use crate::reader::Sel;
use crate::{AccountItem, Event, HistoryError, Listing, Release, Settings, Status, schema};
use rusqlite::{Connection, OptionalExtension, params};
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Rows a retention batch deletes (one statement, a key range).
const RETENTION_BATCH: u64 = 1_000;

/// Rows one retention step deletes at most, in one transaction: a
/// longer backlog goes on after the next commit, so the writer writes
/// between steps and never stalls for a whole pass.
const RETENTION_PASS: u64 = 5_000;

/// A run that starts this much after the store's end records a `skipped`
/// gap (a continued run starts at its carry's grid point, closer).
const SKIP_MIN: u64 = 60 * NS;

/// Symbols a retention step reads from `instruments` at a time.
const RETENTION_PAGE: u64 = 1_000;

/// The largest instant a row holds (SQLite's integers are `i64`).
const MAX_T: u64 = i64::MAX.unsigned_abs();

/// Simulated ns between two retention passes: one hour.
const RETENTION_EVERY: u64 = 3_600 * NS;

/// A stored integer: SQLite's are `i64`.
pub(crate) fn int(v: u64) -> Result<i64, HistoryError> {
    i64::try_from(v).map_err(|_| HistoryError::Corrupt(format!("{v} does not fit a row")))
}

/// A stored integer read back.
pub(crate) fn uint(v: i64) -> Result<u64, HistoryError> {
    u64::try_from(v).map_err(|_| HistoryError::Corrupt(format!("negative {v} in a row")))
}

/// A stored decimal read back.
pub(crate) fn dec(s: &str) -> Result<Decimal, HistoryError> {
    Decimal::from_str(s).map_err(|_| HistoryError::Corrupt(format!("{s} is not a decimal")))
}

/// A stored `u128` read back.
pub(crate) fn wide(s: &str) -> Result<u128, HistoryError> {
    s.parse()
        .map_err(|_| HistoryError::Corrupt(format!("{s} is not a sum")))
}

/// An open bar and whether it changed since its last write.
#[derive(Debug, Clone, Copy)]
struct Open<B> {
    bar: B,
    dirty: bool,
}

/// The writer's store: one connection, the open bars in memory.
pub struct Store {
    conn: Connection,
    settings: Settings,
    status: Arc<Status>,
    /// `(symbol, level)` to its open bar.
    open: BTreeMap<(String, usize), Open<Bar>>,
    /// Keys whose bar was looked up in the file since the open (or the
    /// last restart): a bar the file holds of the same bucket is
    /// continued, not overwritten.
    seen: BTreeSet<(String, usize)>,
    open_index: [Option<Open<IndexBar>>; 4],
    seen_index: [bool; 4],
    last_t: u64,
    /// The latest event time written (`meta`): where a restart's gap
    /// ends. The same live and in a rebuild, whose last release instants
    /// may differ (an empty release at the end).
    last_event_t: u64,
    /// The latest trade or index time folded: bars that end at or before
    /// it are closed (a trade's time may be before the last release's).
    folded_t: u64,
    run_id: Option<String>,
    in_tx: bool,
    since_commit: u64,
    /// The last `t` of a store that was not closed: a crash gap follows.
    crashed_at: Option<u64>,
    /// The store's end at the last retention pass (`meta`, so across
    /// serves).
    retention_at: u64,
    /// A pass stopped at its bound: the next commit goes on with it.
    retention_left: bool,
    /// The last symbol the pending pass finished: the next step resumes
    /// after it.
    retain_cursor: Option<String>,
    /// Account rows written per account since its last retention check;
    /// an account first written since the open is checked at the next
    /// commit.
    account_since: BTreeMap<u32, u64>,
}

impl Store {
    /// The file opened and its schema created; `quick_check` only after
    /// a store that was not closed (a crash), so a clean start does not
    /// read the whole file.
    fn checked(path: &std::path::Path, busy_ms: u64) -> Result<Connection, HistoryError> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_millis(busy_ms))?;
        // The version first: a file of another version is never written.
        schema::check_version(&conn)?;
        if schema::version(&conn)?.is_some() && schema::get(&conn, "clean")?.as_deref() != Some("1")
        {
            let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
            if check != "ok" {
                return Err(HistoryError::Damaged(check));
            }
        }
        schema::create(&conn)?;
        Ok(conn)
    }

    /// Opens (or creates) the store at `settings.path`. A damaged file (a
    /// corruption error, not a database, or a failed `quick_check`) is
    /// moved aside with its `-wal` and `-shm`, and a new one created.
    ///
    /// # Errors
    ///
    /// Any other error: the file is left as it is (busy, IO, a full disk,
    /// a bad path, another schema version).
    pub fn open(settings: Settings, status: Arc<Status>) -> Result<Self, HistoryError> {
        let side = |p: &std::path::Path, ext: &str| {
            let mut n = p.as_os_str().to_owned();
            n.push(ext);
            std::path::PathBuf::from(n)
        };
        // SQLite may unlink a `-wal` or `-shm` it cannot use while it
        // opens a damaged file: a link taken first keeps them for the
        // aside copy (a crash leaves them; a clean close does not).
        let kept: Vec<(&str, std::path::PathBuf)> = ["-wal", "-shm"]
            .into_iter()
            .filter_map(|ext| {
                let from = side(&settings.path, ext);
                let keep = side(&settings.path, &format!("{ext}.keep"));
                let _ = std::fs::remove_file(&keep);
                std::fs::hard_link(&from, &keep).ok().map(|()| (ext, keep))
            })
            .collect();
        let opened = Self::checked(&settings.path, settings.busy_ms);
        let conn = match opened {
            Ok(c) => {
                for (_, keep) in &kept {
                    let _ = std::fs::remove_file(keep);
                }
                c
            }
            Err(e) if e.is_corruption() => {
                // Set aside, not repaired: a rebuild restores it (section 8).
                let aside = aside_name(&settings.path);
                eprintln!(
                    "history: {} is damaged ({e}): moved to {}",
                    settings.path.display(),
                    aside.display()
                );
                let moved = |from: &std::path::Path, to: std::path::PathBuf| {
                    std::fs::rename(from, to).map_err(|e| {
                        HistoryError::Corrupt(format!("moving {} aside: {e}", from.display()))
                    })
                };
                moved(&settings.path, aside.clone())?;
                for ext in ["-wal", "-shm"] {
                    let from = side(&settings.path, ext);
                    match kept.iter().find(|(x, _)| *x == ext) {
                        Some((_, keep)) => {
                            moved(keep, side(&aside, ext))?;
                            let _ = std::fs::remove_file(&from);
                        }
                        None if from.exists() => moved(&from, side(&aside, ext))?,
                        None => {}
                    }
                }
                let c = Connection::open(&settings.path)?;
                c.busy_timeout(std::time::Duration::from_millis(settings.busy_ms))?;
                schema::create(&c)?;
                c
            }
            Err(e) => {
                for (_, keep) in &kept {
                    let _ = std::fs::remove_file(keep);
                }
                return Err(e);
            }
        };
        let num = |key: &str| -> Result<u64, HistoryError> {
            Ok(schema::get(&conn, key)?
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0))
        };
        let last_t = num("last_t")?;
        let last_event_t = num("last_event_t")?;
        let streak = num("restart_streak")?;
        let retention_at = num("retention_at")?;
        let run_id = schema::get(&conn, "run")?;
        let clean = schema::get(&conn, "clean")?;
        status.restart_streak.store(streak, Ordering::Relaxed);
        // Not clean until closed: a crash leaves this.
        schema::set(&conn, "clean", "0")?;
        let crashed_at = (clean.as_deref() == Some("0") && last_t > 0).then_some(last_t);
        status.opened.store(true, Ordering::Relaxed);
        Ok(Self {
            conn,
            settings,
            status,
            open: BTreeMap::new(),
            seen: BTreeSet::new(),
            open_index: [None; 4],
            seen_index: [false; 4],
            last_t,
            last_event_t,
            folded_t: 0,
            run_id,
            in_tx: false,
            since_commit: 0,
            crashed_at,
            retention_at,
            retention_left: false,
            retain_cursor: None,
            account_since: BTreeMap::new(),
        })
    }

    /// The connection, for tests and the rebuild.
    #[must_use]
    pub const fn connection(&self) -> &Connection {
        &self.conn
    }

    /// The last simulated instant written.
    #[must_use]
    pub const fn last_t(&self) -> u64 {
        self.last_t
    }

    /// Releases applied since the last commit.
    #[must_use]
    pub const fn pending(&self) -> u64 {
        self.since_commit
    }

    fn begin(&mut self) -> Result<(), HistoryError> {
        if !self.in_tx {
            self.conn.execute_batch("BEGIN")?;
            self.in_tx = true;
        }
        Ok(())
    }

    /// Applies one release.
    ///
    /// # Errors
    ///
    /// A write the file refused.
    pub fn apply(&mut self, r: &Release) -> Result<(), HistoryError> {
        self.begin()?;
        // The crash gap first: a run that goes back then clips it.
        if let Some(at) = self.crashed_at.take() {
            self.gap(at, r.release_t.max(at), "crash", 0)?;
        }
        if self.run_id.as_deref() != Some(r.run_id.as_str()) {
            self.new_run(r)?;
        }
        // Releases dropped before this one: the gap is where they were.
        if let Some(d) = self.status.take_drops(Some(r.release_t)) {
            self.gap(self.last_t.min(d.first), d.last, "overflow", d.n)?;
        }
        for e in &r.events {
            let t = match e {
                Event::Listed(l) => l.t,
                Event::Status { t, .. }
                | Event::Trade { t, .. }
                | Event::Index { t, .. }
                | Event::Funding { t, .. }
                | Event::Settlement { t, .. } => *t,
                Event::Lost { .. } => 0,
            };
            self.last_event_t = self.last_event_t.max(t);
            match e {
                Event::Trade {
                    symbol,
                    t,
                    price,
                    qty,
                } => self.trade(symbol, *t, *price, *qty)?,
                Event::Index { t, value } => self.index(*t, *value)?,
                Event::Listed(l) => self.listed(l)?,
                Event::Status { symbol, status, t } => self.status(symbol, status, *t)?,
                Event::Lost { from, to } => self.gap(*from, (*to).max(*from), "resubscribe", 0)?,
                Event::Funding {
                    symbol,
                    t,
                    rate,
                    premium,
                    interest,
                    mark,
                } => {
                    self.conn.execute(
                        "INSERT OR REPLACE INTO funding(symbol, t, rate, premium, interest, mark,
                           seg)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, (SELECT MAX(seg) FROM segments))",
                        params![
                            symbol,
                            int(*t)?,
                            rate.to_string(),
                            premium.to_string(),
                            interest.to_string(),
                            mark.to_string()
                        ],
                    )?;
                }
                Event::Settlement { expiry, t, price } => {
                    self.conn.execute(
                        "INSERT OR REPLACE INTO settlements(expiry, t, price, seg)
                         VALUES (?1, ?2, ?3, (SELECT MAX(seg) FROM segments))",
                        params![int(*expiry)?, int(*t)?, price.to_string()],
                    )?;
                }
            }
        }
        self.last_t = self.last_t.max(r.release_t);
        self.since_commit += 1;
        self.status.written.fetch_add(1, Ordering::Relaxed);
        // On event time, which a rebuild shares with the live writer (a
        // release instant differs by the feed's latency).
        if self.last_event_t >= self.retention_at.saturating_add(RETENTION_EVERY) {
            self.retention_at = self.last_event_t;
            self.retention_left = true;
        }
        Ok(())
    }

    /// Applies the accounts' rows or a run mark (no market row, no time).
    ///
    /// # Errors
    ///
    /// A write the file refused.
    pub fn apply_account(&mut self, a: &AccountItem) -> Result<(), HistoryError> {
        self.begin()?;
        let mut written = Vec::new();
        crate::account::apply(&self.conn, a, &mut written)?;
        // Without a cap nothing is tracked.
        if self.settings.retention.account_rows.is_some() {
            let slack = self.account_slack();
            for account in written {
                let n = self.account_since.entry(account).or_insert(slack);
                *n = n.saturating_add(1);
            }
        }
        self.since_commit += 1;
        Ok(())
    }

    /// Rows an account takes between two retention checks: a sixteenth of
    /// the cap, so the store holds at most that many past it.
    fn account_slack(&self) -> u64 {
        self.settings
            .retention
            .account_rows
            .map_or(u64::MAX, |cap| (cap / 16).max(1))
    }

    /// The account retention, inside the open transaction: each account
    /// written past the slack since its last check keeps its newest rows.
    fn retain_accounts(&mut self) -> Result<(), HistoryError> {
        let Some(cap) = self.settings.retention.account_rows else {
            self.account_since.clear();
            return Ok(());
        };
        let slack = self.account_slack();
        let due: Vec<u32> = self
            .account_since
            .iter_mut()
            .filter(|(_, n)| **n >= slack)
            .map(|(a, n)| {
                *n = 0;
                *a
            })
            .collect();
        if !due.is_empty() {
            crate::account::retain(&self.conn, &due, cap)?;
        }
        Ok(())
    }

    /// A run's first release: time going back starts a segment.
    fn new_run(&mut self, r: &Release) -> Result<(), HistoryError> {
        // A run that starts well after the store's end (a start after an
        // expiry): the store misses nothing there, it was not simulated.
        if self.last_t > 0 && r.run_start > self.last_t.saturating_add(SKIP_MIN) {
            self.gap(self.last_t, r.run_start, "skipped", 0)?;
        }
        if self.last_t > 0 && r.run_start < self.last_t {
            let streak = self.status.restart_streak.fetch_add(1, Ordering::Relaxed) + 1;
            self.restart_from(r.run_start)?;
            if streak >= self.settings.restart_warn {
                self.status.restart_warning.store(true, Ordering::Relaxed);
                eprintln!(
                    "history: WARNING: run {} starts before the store's end for the {streak}th \
                     run in a row; each such run starts a new segment that hides the history after its \
                     start (kept, not deleted). Is soft continuity off?",
                    r.run_id
                );
            }
        } else if self.run_id.is_some() {
            self.status.restart_streak.store(0, Ordering::Relaxed);
            self.status.restart_warning.store(false, Ordering::Relaxed);
        }
        schema::set(
            &self.conn,
            "restart_streak",
            &self
                .status
                .restart_streak
                .load(Ordering::Relaxed)
                .to_string(),
        )?;
        self.run_id = Some(r.run_id.clone());
        Ok(())
    }

    /// Time going back: a new segment from `s`
    /// (`docs/design/history-store.md` section 3.4). Nothing is deleted:
    /// the earlier segments are cut at `s` (a read of the lineage sees a
    /// row of theirs only when its bucket ends by `s`), and the coarse
    /// bars that straddle `s` are folded again, into the new segment,
    /// from the finer ones the lineage holds before it. The work is one
    /// small fold a symbol, never the overlap.
    fn restart_from(&mut self, s: u64) -> Result<(), HistoryError> {
        // The earlier run's open bars are written first, into its own
        // segment, as its close would have (a live serve closes each run).
        self.flush_open()?;
        // The symbols to fold: those with open bars, and those listed by
        // `s` and not expired before its day (no other can hold a row in
        // the straddling day), each read on its key range.
        let mut symbols: BTreeSet<String> = self.open.keys().map(|(s, _)| s.clone()).collect();
        {
            let mut q = self.conn.prepare(
                "SELECT DISTINCT symbol FROM instruments
                 WHERE listed_t <= ?1 AND (expiry = 0 OR expiry >= ?2)",
            )?;
            for sym in q.query_map(params![int(s)?, int(bucket(s, 86_400))?], |r| {
                r.get::<_, String>(0)
            })? {
                symbols.insert(sym?);
            }
        }
        // A finer level retention may have aged before the straddling
        // bucket: the fold cannot hold those trades, a gap says so.
        let ret = self.settings.retention;
        let aged = |ages: &[Option<u64>]| {
            ages.iter()
                .flatten()
                .map(|a| self.retention_at.saturating_sub(a.saturating_mul(NS)))
                .max()
        };
        let aged_1s = aged(&[ret.linear_1s, ret.option_1s]);
        let aged_1m = aged(&[ret.linear_1m, ret.option_1m_after_expiry]);
        self.open.clear();
        self.seen.clear();
        self.open_index = [None; 4];
        self.seen_index = [false; 4];
        // The closing segment's end, then every earlier segment's cut.
        self.conn.execute(
            "UPDATE segments SET end_t = MAX(end_t, ?1) WHERE seg = (SELECT MAX(seg) FROM segments)",
            params![int(self.last_event_t)?],
        )?;
        self.conn
            .execute("UPDATE segments SET cut = MIN(cut, ?1)", params![int(s)?])?;
        self.conn.execute(
            "INSERT INTO segments(seg, start_t, cut, end_t)
             SELECT MAX(seg) + 1, ?1, ?2, ?1 FROM segments",
            params![int(s)?, int(crate::schema::OPEN_CUT)?],
        )?;
        // The point where the lineage changes timeline (a marker, not
        // missing data: the new segment's rows follow it).
        self.gap(s, s, "restart", 0)?;
        for (fine, coarse) in [(1, 60), (60, 3_600), (3_600, 86_400)] {
            let from = bucket(s, coarse);
            if from == s {
                continue;
            }
            let lost = match fine {
                1 => aged_1s,
                60 => aged_1m,
                _ => None,
            };
            if lost.is_some_and(|c| from < c) {
                self.gap(from, s, "retained", 0)?;
            }
            for sym in &symbols {
                let fine_bars =
                    crate::reader::bars_between(&self.conn, Sel::Lineage, sym, fine, from, s)?;
                for b in fold(&fine_bars, coarse) {
                    write_bar(&self.conn, sym, coarse, &b)?;
                }
            }
            let fine_index = crate::reader::index_between(&self.conn, Sel::Lineage, fine, from, s)?;
            for b in fold_index(&fine_index, coarse) {
                write_index(&self.conn, coarse, &b)?;
            }
        }
        // Retention follows the new timeline: its next pass is an hour of
        // it away, not an hour past the abandoned end.
        self.retention_at = s;
        self.retention_left = false;
        self.retain_cursor = None;
        self.last_t = s;
        self.last_event_t = s;
        self.folded_t = s;
        Ok(())
    }

    fn trade(&mut self, symbol: &str, t: u64, price: u128, qty: u64) -> Result<(), HistoryError> {
        let Ok(price) = u64::try_from(price) else {
            self.status.skipped.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        };
        if int(price).is_err() || int(qty).is_err() {
            self.status.skipped.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
        self.folded_t = self.folded_t.max(t);
        let key0 = (symbol.to_owned(), 0);
        if self
            .open
            .get(&key0)
            .is_some_and(|o| o.bar.t > bucket(t, LEVELS[0]))
        {
            self.status.skipped.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
        for (k, tf) in LEVELS.iter().enumerate() {
            let b = bucket(t, *tf);
            let key = (symbol.to_owned(), k);
            if self.seen.insert(key.clone())
                && let Some(row) = load_bar(&self.conn, symbol, *tf, b)?
            {
                self.open.insert(
                    key.clone(),
                    Open {
                        bar: row,
                        dirty: false,
                    },
                );
            }
            let one = Bar::first(b, price, qty);
            match self.open.get_mut(&key) {
                Some(o) if o.bar.t == b => {
                    o.bar.merge(&one);
                    o.dirty = true;
                }
                Some(o) if o.bar.t < b => {
                    if o.dirty {
                        write_bar(&self.conn, symbol, *tf, &o.bar)?;
                    }
                    *o = Open {
                        bar: one,
                        dirty: true,
                    };
                }
                Some(_) => {}
                None => {
                    self.open.insert(
                        key,
                        Open {
                            bar: one,
                            dirty: true,
                        },
                    );
                }
            }
        }
        Ok(())
    }

    fn index(&mut self, t: u64, v: Decimal) -> Result<(), HistoryError> {
        if self.open_index[0].is_some_and(|o| o.bar.t > bucket(t, LEVELS[0])) {
            return Ok(());
        }
        for (k, tf) in LEVELS.iter().enumerate() {
            let b = bucket(t, *tf);
            if !self.seen_index[k] {
                self.seen_index[k] = true;
                if let Some(row) = load_index(&self.conn, *tf, b)? {
                    self.open_index[k] = Some(Open {
                        bar: row,
                        dirty: false,
                    });
                }
            }
            let one = IndexBar::first(b, v);
            match &mut self.open_index[k] {
                Some(o) if o.bar.t == b => {
                    o.bar.merge(&one);
                    o.dirty = true;
                }
                Some(o) if o.bar.t < b => {
                    if o.dirty {
                        write_index(&self.conn, *tf, &o.bar)?;
                    }
                    *o = Open {
                        bar: one,
                        dirty: true,
                    };
                }
                Some(_) => {}
                slot @ None => {
                    *slot = Some(Open {
                        bar: one,
                        dirty: true,
                    })
                }
            }
        }
        Ok(())
    }

    /// A status change: on the symbol's row of the current segment, made
    /// from its newest listing the lineage shows when the segment has
    /// none yet (a listing of an earlier run), so an earlier segment's
    /// row keeps its own timeline's status.
    fn status(&mut self, symbol: &str, status: &str, t: u64) -> Result<(), HistoryError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO instruments(symbol, kind, underlying, quote, expiry, strike,
               put_call, tick, lot, contract_size, settlement, min_qty, max_qty, fee_schedule,
               listing_time, settlement_window, listed_t, status, status_t, last_id, seg)
             SELECT x.symbol, x.kind, x.underlying, x.quote, x.expiry, x.strike, x.put_call,
               x.tick, x.lot, x.contract_size, x.settlement, x.min_qty, x.max_qty,
               x.fee_schedule, x.listing_time, x.settlement_window, x.listed_t, x.status,
               x.status_t, x.last_id, (SELECT MAX(seg) FROM segments)
             FROM instruments x JOIN segments g ON g.seg = x.seg
             WHERE x.symbol = ?1 AND x.listed_t < g.cut ORDER BY x.seg DESC LIMIT 1",
            [symbol],
        )?;
        self.conn.execute(
            "UPDATE instruments SET status = ?2, status_t = ?3
             WHERE symbol = ?1 AND seg = (SELECT MAX(seg) FROM segments)",
            params![symbol, status, int(t)?],
        )?;
        Ok(())
    }

    fn listed(&mut self, l: &Listing) -> Result<(), HistoryError> {
        let held: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT x.tick, x.lot FROM instruments x JOIN segments g ON g.seg = x.seg
                 WHERE x.symbol = ?1 AND x.listed_t < g.cut ORDER BY x.seg DESC LIMIT 1",
                [&l.symbol],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((tick, lot)) = held
            && (tick != l.tick || lot != l.lot)
        {
            // Its old bars would mean other prices.
            self.conn
                .execute("DELETE FROM bars WHERE symbol = ?1", [&l.symbol])?;
            self.open.retain(|(s, _), _| *s != l.symbol);
            self.seen.retain(|(s, _)| *s != l.symbol);
            self.gap(l.t, l.t, "relisted", 0)?;
        }
        self.conn.execute(
            "INSERT INTO instruments(symbol, kind, underlying, quote, expiry, strike, put_call,
               tick, lot, contract_size, settlement, min_qty, max_qty, fee_schedule,
               listing_time, settlement_window, listed_t, status, status_t, last_id, seg)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?13, ?14, ?15, ?16, ?17, ?18,
               ?11, 'Active', ?11, ?12, (SELECT MAX(seg) FROM segments))
             ON CONFLICT(symbol, seg) DO UPDATE SET kind = excluded.kind,
               underlying = excluded.underlying, quote = excluded.quote,
               expiry = excluded.expiry, strike = excluded.strike,
               put_call = excluded.put_call, tick = excluded.tick, lot = excluded.lot,
               contract_size = excluded.contract_size, settlement = excluded.settlement,
               min_qty = excluded.min_qty, max_qty = excluded.max_qty,
               fee_schedule = excluded.fee_schedule, listing_time = excluded.listing_time,
               settlement_window = excluded.settlement_window, status = 'Active',
               status_t = excluded.status_t, last_id = excluded.last_id,
               listed_t = MIN(listed_t, excluded.listed_t)",
            params![
                l.symbol,
                l.kind,
                l.underlying,
                l.quote,
                int(l.expiry)?,
                l.strike.map(|s| s.to_string()),
                l.put_call,
                l.tick,
                l.lot,
                l.contract_size,
                int(l.t)?,
                l.id,
                l.settlement,
                int(l.min_qty)?,
                int(l.max_qty)?,
                l.fee_schedule,
                int(l.listing_time)?,
                l.settlement_window.map(int).transpose()?
            ],
        )?;
        Ok(())
    }

    /// Records a gap.
    ///
    /// # Errors
    ///
    /// A write the file refused.
    pub fn gap(
        &mut self,
        from: u64,
        to: u64,
        reason: &str,
        releases: u64,
    ) -> Result<(), HistoryError> {
        self.begin()?;
        self.conn.execute(
            "INSERT INTO gaps(t_from, t_to, reason, releases, seg)
             VALUES (?1, ?2, ?3, ?4, (SELECT MAX(seg) FROM segments))",
            params![int(from)?, int(to)?, reason, int(releases)?],
        )?;
        Ok(())
    }

    /// Writes the open bars that changed, the store's end, and commits.
    ///
    /// # Errors
    ///
    /// A write the file refused.
    pub fn commit(&mut self) -> Result<(), HistoryError> {
        if !self.in_tx {
            return Ok(());
        }
        self.flush_open()?;
        self.retain_accounts()?;
        // A closed second's bar is final: only the open ones stay held.
        let folded = self.folded_t;
        self.open
            .retain(|(_, k), o| o.bar.t.saturating_add(LEVELS[*k] * NS) > folded);
        schema::set(&self.conn, "last_t", &self.last_t.to_string())?;
        schema::set(&self.conn, "last_event_t", &self.last_event_t.to_string())?;
        schema::set(&self.conn, "retention_at", &self.retention_at.to_string())?;
        // The current segment's end, for a read of it once it is earlier.
        self.conn.execute(
            "UPDATE segments SET end_t = MAX(end_t, ?1) WHERE seg = (SELECT MAX(seg) FROM segments)",
            params![int(self.last_event_t)?],
        )?;
        if let Some(run) = &self.run_id {
            schema::set(&self.conn, "run", run)?;
        }
        self.conn.execute_batch("COMMIT")?;
        self.in_tx = false;
        self.since_commit = 0;
        if self.retention_left {
            self.retain_pass()?;
        }
        Ok(())
    }

    /// Writes the open bars that changed (inside the open transaction).
    fn flush_open(&mut self) -> Result<(), HistoryError> {
        for ((sym, k), o) in &mut self.open {
            if o.dirty {
                write_bar(&self.conn, sym, LEVELS[*k], &o.bar)?;
                o.dirty = false;
            }
        }
        for (k, slot) in self.open_index.iter_mut().enumerate() {
            if let Some(o) = slot
                && o.dirty
            {
                write_index(&self.conn, LEVELS[k], &o.bar)?;
                o.dirty = false;
            }
        }
        Ok(())
    }

    /// Commits and marks the file closed cleanly.
    ///
    /// # Errors
    ///
    /// A write the file refused.
    pub fn close(mut self) -> Result<(), HistoryError> {
        // Drops not yet placed, and a run cut before its last release:
        // gaps, so the store is clean but says what it misses.
        if let Some(d) = self.status.take_drops(None) {
            self.gap(self.last_t.min(d.first), d.last, "overflow", d.n)?;
        }
        let cut = self.status.cut_at.load(Ordering::Relaxed);
        if cut > 0 {
            self.gap(self.last_t, cut.max(self.last_t), "shutdown", 0)?;
        }
        self.retention_left = false;
        self.commit()?;
        schema::set(&self.conn, "clean", "1")?;
        Ok(())
    }

    /// The retention of the design's section 5: per symbol and level a
    /// range of the key, in batches of 1,000 rows, at most
    /// 5,000 rows and about 200 ms a call; a pass not done goes on at the next
    /// commit. Each call is its own transaction.
    ///
    /// # Errors
    ///
    /// A delete the file refused.
    pub fn retain(&mut self) -> Result<(), HistoryError> {
        self.retention_at = self.last_event_t;
        self.retain_cursor = None;
        self.retention_left = false;
        self.commit()?;
        self.retain_pass()
    }

    /// A retention pass stopped at its bound and goes on at the next
    /// commit.
    #[must_use]
    pub const fn retention_pending(&self) -> bool {
        self.retention_left
    }

    /// One bounded step of a pending pass (what the next commit would
    /// run), for the bench.
    ///
    /// # Errors
    ///
    /// A delete the file refused.
    pub fn retain_step(&mut self) -> Result<(), HistoryError> {
        self.retain_pass()
    }

    /// One bounded pass at the store's end of the last trigger, so a
    /// rebuild cuts where the live writer did.
    fn retain_pass(&mut self) -> Result<(), HistoryError> {
        self.retention_left = false;
        if self.in_tx {
            self.commit()?;
        }
        let now = self.retention_at;
        let ret = self.settings.retention;
        let cut = |age: Option<u64>| age.map(|a| now.saturating_sub(a.saturating_mul(NS)));
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_millis(self.settings.retention_step_ms);
        let mut budget = RETENTION_PASS;
        // The walk resumes after the last symbol a step finished, a page
        // of symbols at a time, so a long `instruments` table is walked
        // once a pass, never from its start at each step. A symbol's kind
        // and expiry are its newest listing's.
        let after = self.retain_cursor.clone().unwrap_or_default();
        let kinds: Vec<(String, bool, u64)> = {
            let mut q = self.conn.prepare_cached(
                "SELECT symbol, kind = 'Option', expiry, MAX(seg) FROM instruments
                 WHERE symbol > ?1 GROUP BY symbol ORDER BY symbol LIMIT ?2",
            )?;
            q.query_map(params![after, int(RETENTION_PAGE)?], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?))
            })?
            .map(|r| r.map(|(s, o, e)| (s, o, u64::try_from(e).unwrap_or(0))))
            .collect::<Result<_, _>>()?
        };
        self.conn.execute_batch("BEGIN")?;
        self.in_tx = true;
        let mut walked = true;
        for (sym, option, expiry) in &kinds {
            let mut work = Vec::new();
            let one = if *option {
                cut(ret.option_1s)
            } else {
                cut(ret.linear_1s)
            };
            if let Some(c) = one {
                work.push((1, c));
            }
            let minute = if *option {
                ret.option_1m_after_expiry.and_then(|age| {
                    // Every 1 m bar once expired more than `age` ago.
                    (*expiry > 0 && expiry.saturating_add(age.saturating_mul(NS)) < now)
                        .then_some(u64::MAX)
                })
            } else {
                cut(ret.linear_1m)
            };
            if let Some(c) = minute {
                work.push((60, c));
            }
            let mut complete = true;
            for (tf, c) in work {
                let (n, all) = self.delete_bars(sym, tf, c.min(MAX_T), budget, deadline)?;
                budget = budget.saturating_sub(n);
                if !all {
                    complete = false;
                    break;
                }
            }
            if !complete {
                walked = false;
                break;
            }
            self.retain_cursor = Some(sym.clone());
            if budget == 0 || std::time::Instant::now() >= deadline {
                walked = false;
                break;
            }
        }
        let mut done =
            walked && kinds.len() < usize::try_from(RETENTION_PAGE).unwrap_or(usize::MAX);
        if done {
            // The index rows: bounded by the budget, so the pass ends even
            // when the symbols took the step's time.
            for (tf, c) in [(1, cut(ret.linear_1s)), (60, cut(ret.linear_1m))] {
                if let Some(c) = c {
                    if budget == 0 {
                        done = false;
                        break;
                    }
                    let n = self.delete_index(tf, c, budget)?;
                    if n >= budget {
                        done = false;
                    }
                    budget = budget.saturating_sub(n);
                }
            }
        }
        self.conn.execute_batch("COMMIT")?;
        self.in_tx = false;
        if done {
            self.retain_cursor = None;
        }
        // Not done: the walk goes on from the cursor after the next commit.
        self.retention_left = !done;
        Ok(())
    }

    /// Deletes `symbol`'s bars at `tf` before `c`, oldest first, a batch
    /// at least and then until `budget` rows or the step's `deadline`:
    /// the rows deleted, and whether none before `c` is left.
    fn delete_bars(
        &self,
        symbol: &str,
        tf: u64,
        c: u64,
        budget: u64,
        deadline: std::time::Instant,
    ) -> Result<(u64, bool), HistoryError> {
        let mut done = 0;
        loop {
            let n = RETENTION_BATCH.min(budget.saturating_sub(done)).max(1);
            // The batch's end on the key: the `n`th row's `t`, or `c`.
            let end: Option<i64> = self
                .conn
                .prepare_cached(
                    "SELECT t FROM bars WHERE symbol = ?1 AND tf = ?2 AND t < ?3
                     ORDER BY t LIMIT 1 OFFSET ?4",
                )?
                .query_row(params![symbol, int(tf)?, int(c)?, int(n)?], |r| r.get(0))
                .optional()?;
            let until = end.unwrap_or(int(c)?);
            let k = self
                .conn
                .prepare_cached("DELETE FROM bars WHERE symbol = ?1 AND tf = ?2 AND t < ?3")?
                .execute(params![symbol, int(tf)?, until])?;
            done += u64::try_from(k).unwrap_or(u64::MAX);
            if end.is_none() || k == 0 {
                return Ok((done, true));
            }
            if done >= budget || std::time::Instant::now() >= deadline {
                return Ok((done, false));
            }
        }
    }

    /// Deletes the index bars at `tf` before `c`, at most `budget` rows.
    fn delete_index(&self, tf: u64, c: u64, budget: u64) -> Result<u64, HistoryError> {
        let n = self.conn.execute(
            "DELETE FROM index_bars WHERE tf = ?1 AND t < MIN(?2, COALESCE(
               (SELECT t FROM index_bars WHERE tf = ?1 AND t < ?2 ORDER BY t
                LIMIT 1 OFFSET ?3), ?2))",
            params![int(tf)?, int(c)?, int(budget)?],
        )?;
        Ok(u64::try_from(n).unwrap_or(u64::MAX))
    }
}

fn write_bar(conn: &Connection, symbol: &str, tf: u64, b: &Bar) -> Result<(), HistoryError> {
    conn.prepare_cached(
        "INSERT INTO bars(symbol, tf, t, open, high, low, close, volume, pq, trades, seg)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, (SELECT MAX(seg) FROM segments))
         ON CONFLICT(symbol, tf, t, seg) DO UPDATE SET open = excluded.open,
           high = excluded.high, low = excluded.low, close = excluded.close,
           volume = excluded.volume, pq = excluded.pq, trades = excluded.trades",
    )?
    .execute(params![
        symbol,
        int(tf)?,
        int(b.t)?,
        int(b.open)?,
        int(b.high)?,
        int(b.low)?,
        int(b.close)?,
        int(b.volume)?,
        b.pq.to_string(),
        int(b.trades)?
    ])?;
    Ok(())
}

fn write_index(conn: &Connection, tf: u64, b: &IndexBar) -> Result<(), HistoryError> {
    conn.prepare_cached(
        "INSERT INTO index_bars(tf, t, open, high, low, close, seg)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, (SELECT MAX(seg) FROM segments))
         ON CONFLICT(tf, t, seg) DO UPDATE SET open = excluded.open, high = excluded.high,
           low = excluded.low, close = excluded.close",
    )?
    .execute(params![
        int(tf)?,
        int(b.t)?,
        b.open.to_string(),
        b.high.to_string(),
        b.low.to_string(),
        b.close.to_string()
    ])?;
    Ok(())
}

fn load_bar(conn: &Connection, symbol: &str, tf: u64, t: u64) -> Result<Option<Bar>, HistoryError> {
    crate::reader::bars_between(conn, Sel::Lineage, symbol, tf, t, t.saturating_add(1))
        .map(|v| v.into_iter().next())
}

fn load_index(conn: &Connection, tf: u64, t: u64) -> Result<Option<IndexBar>, HistoryError> {
    crate::reader::index_between(conn, Sel::Lineage, tf, t, t.saturating_add(1))
        .map(|v| v.into_iter().next())
}

/// `<path>.corrupt-<unix seconds>`, with `-<n>` when that name is taken
/// (a second file set aside in the same second keeps the first).
fn aside_name(path: &std::path::Path) -> std::path::PathBuf {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let named = |n: u32| {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".corrupt-{secs}"));
        if n > 0 {
            name.push(format!("-{n}"));
        }
        std::path::PathBuf::from(name)
    };
    (0..)
        .map(named)
        .find(|p| !p.exists())
        .unwrap_or_else(|| named(0))
}
