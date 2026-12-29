//! The accounts' fills and cash movements across runs, and the runs
//! themselves (ADR 0026 addendum: fills history).
//!
//! The edge's report stores hold the current run only (ADR 0026 item 6):
//! these tables keep each external account's fills, auto-deleveraging
//! closes, funding payments and settlements of every run, keyed by
//! account, run and the output that made them, so a user can audit the
//! cash of an earlier run (`GET /api/v1/fills?runId=`). They are written
//! by the edge's hub through the history writer's bounded channel, never
//! by the core: no hash, manifest or replay reads them. They are not
//! rebuilt from the tapes: a fill's report (its `clOrdId`, `session`,
//! `acctSeq` and order state) is the edge's routing of the run, which
//! the tapes do not hold; the run files keep every fill as an output.

use crate::HistoryError;
use crate::store::{int, uint};
use rusqlite::{Connection, OptionalExtension, params};

/// The tables, created with the store's (`schema::create`).
pub(crate) const TABLES: &str = "
CREATE TABLE IF NOT EXISTS runs(
  n INTEGER PRIMARY KEY, run_id TEXT NOT NULL UNIQUE, status TEXT NOT NULL,
  start_wall INTEGER NOT NULL, end_wall INTEGER, start_t INTEGER NOT NULL,
  end_t INTEGER);
CREATE TABLE IF NOT EXISTS fills(
  account INTEGER NOT NULL, run_id TEXT NOT NULL, seq INTEGER NOT NULL,
  idx INTEGER NOT NULL, acct_seq INTEGER NOT NULL, t INTEGER NOT NULL,
  kind TEXT NOT NULL, symbol TEXT NOT NULL, side TEXT NOT NULL, liquidity TEXT,
  price TEXT, qty INTEGER NOT NULL, fee TEXT NOT NULL, realised TEXT NOT NULL,
  report TEXT NOT NULL, UNIQUE(account, run_id, seq, idx));
CREATE INDEX IF NOT EXISTS fills_page ON fills(account, run_id, acct_seq);
CREATE INDEX IF NOT EXISTS fills_age ON fills(account);
CREATE TABLE IF NOT EXISTS cash(
  account INTEGER NOT NULL, run_id TEXT NOT NULL, seq INTEGER NOT NULL,
  idx INTEGER NOT NULL, kind TEXT NOT NULL, symbol TEXT NOT NULL,
  t INTEGER NOT NULL, lots INTEGER NOT NULL, price TEXT, amount TEXT NOT NULL,
  position_side TEXT NOT NULL DEFAULT '',
  UNIQUE(account, run_id, seq, idx, kind, symbol, position_side));
CREATE INDEX IF NOT EXISTS cash_age ON cash(account);
CREATE TABLE IF NOT EXISTS account_runs(
  account INTEGER NOT NULL, run_id TEXT NOT NULL, latest INTEGER NOT NULL DEFAULT 0,
  pruned INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (account, run_id)) WITHOUT ROWID;
";

/// Adds `cash.position_side` (ADR 0028) to a file written before it: a
/// hedged account's expiry has a row per leg, which the old unique key would
/// take for one. The table is copied, rows and row ids, in one transaction;
/// the schema version does not move, since an earlier build reads and writes
/// the new table as it did the old one.
pub(crate) fn add_position_side(conn: &Connection) -> Result<(), HistoryError> {
    let old: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'cash')
           AND NOT EXISTS(SELECT 1 FROM pragma_table_info('cash') WHERE name = 'position_side')",
        [],
        |r| r.get(0),
    )?;
    if !old {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("ALTER TABLE cash RENAME TO cash_before; DROP INDEX IF EXISTS cash_age;")?;
    tx.execute_batch(TABLES)?;
    tx.execute_batch(
        "INSERT INTO cash(rowid, account, run_id, seq, idx, kind, symbol, t, lots, price, amount)
           SELECT rowid, account, run_id, seq, idx, kind, symbol, t, lots, price, amount
           FROM cash_before ORDER BY rowid;
         DROP TABLE cash_before;",
    )?;
    tx.commit()?;
    Ok(())
}

/// The default number of fill rows, and of cash rows, kept per account
/// across runs (`history.retention.account_rows`): past it the oldest go.
pub const ACCOUNT_ROWS: u64 = 100_000;

/// What the writer is handed for the accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountItem {
    /// A run started: its row, `running`. Any other run still `running`
    /// (a serve that did not end it) becomes `interrupted`.
    RunStarted {
        /// The run.
        run_id: String,
        /// Its start, wall clock, Unix ns.
        wall_ns: u64,
        /// Its start, simulated ns.
        start_t: u64,
    },
    /// A run ended.
    RunEnded {
        /// The run.
        run_id: String,
        /// Its end, wall clock, Unix ns.
        wall_ns: u64,
        /// Its last instant, simulated ns.
        end_t: u64,
        /// `ended` (sealed).
        status: String,
        /// Each external account's last report store position of the run
        /// (its `acctSeq`, a fill's or another report's): the `latest` an
        /// earlier run's page reports, as the run served it. An account
        /// with no report is left out.
        latest: Vec<(u32, u64)>,
    },
    /// Rows of one input of a run.
    Rows {
        /// The run.
        run_id: String,
        /// Its fills and ADL closes.
        fills: Vec<FillRow>,
        /// Its funding payments and settlements.
        cash: Vec<CashRow>,
    },
}

/// One fill (or auto-deleveraging close) of an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillRow {
    /// The account.
    pub account: u32,
    /// The input that produced it (its `execId` is `seq.index`).
    pub seq: u64,
    /// Its index among that input's outputs.
    pub index: u32,
    /// Its position in the account's report store of the run (`acctSeq`).
    pub acct_seq: u64,
    /// The input's time, absolute simulated ns.
    pub t: u64,
    /// `fill` or `adlClose`.
    pub kind: String,
    /// The instrument's symbol.
    pub symbol: String,
    /// `buy` or `sell`.
    pub side: String,
    /// `maker` or `taker`; `None` for an ADL close.
    pub liquidity: Option<String>,
    /// The price in ticks; `None` for an ADL close.
    pub price: Option<u128>,
    /// Lots.
    pub qty: u64,
    /// The fee in cash quanta (negative: a rebate).
    pub fee: i128,
    /// The realised PnL of the leg in cash quanta (ECON 10.3).
    pub realised: i128,
    /// The report as the WebSocket and `GET /api/v1/fills` render it.
    pub report: String,
}

/// One cash movement of an account that is not a fill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CashRow {
    /// The account.
    pub account: u32,
    /// The input that moved it.
    pub seq: u64,
    /// Its output's index.
    pub index: u32,
    /// `funding`, `settlement` or `carrySettled` (a carried position
    /// settled at the run change, ADR 0026).
    pub kind: String,
    /// The instrument's symbol.
    pub symbol: String,
    /// `long` or `short` for a leg of a hedged account settled at its
    /// expiry (ADR 0028), a row per open leg; `None` for a net amount.
    pub position_side: Option<String>,
    /// The input's time, absolute simulated ns.
    pub t: u64,
    /// The position, lots, signed: held at the funding, or closed by the
    /// settlement.
    pub lots: i64,
    /// A settlement's price, decimal; `None` for funding.
    pub price: Option<String>,
    /// The cash moved to the account in quanta (negative: paid); for a leg
    /// what it settled for on its own, which with the realised amounts of
    /// its fills adds up to what it earned.
    pub amount: i128,
}

/// A run the store knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    /// Its order of arrival in the store, from 1: the `before` cursor.
    pub n: u64,
    /// The run id.
    pub run_id: String,
    /// `running`, `ended` or `interrupted`.
    pub status: String,
    /// Its start, wall clock, Unix ns.
    pub start_wall: u64,
    /// Its end, wall clock, Unix ns.
    pub end_wall: Option<u64>,
    /// Its start, simulated ns.
    pub start_t: u64,
    /// Its last instant, simulated ns.
    pub end_t: Option<u64>,
}

/// A page of an account's stored fills of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillPage {
    /// The rows, by `acct_seq`.
    pub rows: Vec<FillRow>,
    /// The last position read: the next page is `through + 1`.
    pub through: u64,
    /// The account's last report store position of the run: its last
    /// report's `acctSeq` (a fill's or not), written at the run's end; for
    /// a run that did not end (`interrupted`), its last stored fill's.
    pub latest: u64,
    /// The oldest position kept, when retention removed the rows the
    /// page asked for.
    pub oldest: Option<u64>,
}

/// Applies `item` inside the writer's transaction; `written` gets the
/// account of each row written, for retention.
pub(crate) fn apply(
    conn: &Connection,
    item: &AccountItem,
    written: &mut Vec<u32>,
) -> Result<(), HistoryError> {
    match item {
        AccountItem::RunStarted {
            run_id,
            wall_ns,
            start_t,
        } => {
            conn.execute(
                "UPDATE runs SET status = 'interrupted' WHERE status = 'running' AND run_id <> ?1",
                [run_id],
            )?;
            conn.execute(
                "INSERT INTO runs(run_id, status, start_wall, start_t) VALUES (?1, 'running', ?2, ?3)
                 ON CONFLICT(run_id) DO UPDATE SET status = 'running'",
                params![run_id, int(*wall_ns)?, int(*start_t)?],
            )?;
        }
        AccountItem::RunEnded {
            run_id,
            wall_ns,
            end_t,
            status,
            latest,
        } => {
            conn.execute(
                "UPDATE runs SET status = ?2, end_wall = ?3, end_t = ?4 WHERE run_id = ?1",
                params![run_id, status, int(*wall_ns)?, int(*end_t)?],
            )?;
            for (account, last) in latest {
                conn.prepare_cached(
                    "INSERT INTO account_runs(account, run_id, latest) VALUES (?1, ?2, ?3)
                     ON CONFLICT(account, run_id) DO UPDATE SET latest = MAX(latest, excluded.latest)",
                )?
                .execute(params![account, run_id, int(*last)?])?;
            }
        }
        AccountItem::Rows {
            run_id,
            fills,
            cash,
        } => {
            for f in fills {
                conn.prepare_cached(
                    "INSERT OR IGNORE INTO fills(account, run_id, seq, idx, acct_seq, t, kind,
                       symbol, side, liquidity, price, qty, fee, realised, report)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                )?
                .execute(params![
                    f.account,
                    run_id,
                    int(f.seq)?,
                    f.index,
                    int(f.acct_seq)?,
                    int(f.t)?,
                    f.kind,
                    f.symbol,
                    f.side,
                    f.liquidity,
                    f.price.map(|p| p.to_string()),
                    int(f.qty)?,
                    f.fee.to_string(),
                    f.realised.to_string(),
                    f.report
                ])?;
                conn.prepare_cached(
                    "INSERT INTO account_runs(account, run_id, latest) VALUES (?1, ?2, ?3)
                     ON CONFLICT(account, run_id) DO UPDATE SET latest = MAX(latest, excluded.latest)",
                )?
                .execute(params![f.account, run_id, int(f.acct_seq)?])?;
                written.push(f.account);
            }
            for c in cash {
                conn.prepare_cached(
                    "INSERT OR IGNORE INTO cash(account, run_id, seq, idx, kind, symbol, t, lots,
                       price, amount, position_side)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                )?
                .execute(params![
                    c.account,
                    run_id,
                    int(c.seq)?,
                    c.index,
                    c.kind,
                    c.symbol,
                    int(c.t)?,
                    c.lots,
                    c.price,
                    c.amount.to_string(),
                    c.position_side.as_deref().unwrap_or_default()
                ])?;
                conn.prepare_cached(
                    "INSERT OR IGNORE INTO account_runs(account, run_id) VALUES (?1, ?2)",
                )?
                .execute(params![c.account, run_id])?;
                written.push(c.account);
            }
        }
    }
    Ok(())
}

/// Keeps the newest `cap` fill rows and `cap` cash rows of each account
/// in `touched` (by arrival): the runs whose fills go record how far, so
/// a read of them says what is missing.
pub(crate) fn retain(conn: &Connection, touched: &[u32], cap: u64) -> Result<u64, HistoryError> {
    let mut deleted = 0;
    for account in touched {
        // The newest row past the cap, by arrival (`rowid`).
        let past: Option<i64> = conn
            .prepare_cached(
                "SELECT rowid FROM fills WHERE account = ?1 ORDER BY rowid DESC LIMIT 1 OFFSET ?2",
            )?
            .query_row(params![account, int(cap)?], |r| r.get(0))
            .optional()?;
        if let Some(past) = past {
            conn.prepare_cached(
                "INSERT INTO account_runs(account, run_id, pruned)
                   SELECT account, run_id, MAX(acct_seq) FROM fills
                   WHERE account = ?1 AND rowid <= ?2 GROUP BY run_id
                 ON CONFLICT(account, run_id) DO UPDATE SET pruned = MAX(pruned, excluded.pruned)",
            )?
            .execute(params![account, past])?;
            let n = conn
                .prepare_cached("DELETE FROM fills WHERE account = ?1 AND rowid <= ?2")?
                .execute(params![account, past])?;
            deleted += u64::try_from(n).unwrap_or(u64::MAX);
        }
        let n = conn
            .prepare_cached(
                "DELETE FROM cash WHERE account = ?1 AND rowid <= (SELECT rowid FROM cash
                   WHERE account = ?1 ORDER BY rowid DESC LIMIT 1 OFFSET ?2)",
            )?
            .execute(params![account, int(cap)?])?;
        deleted += u64::try_from(n).unwrap_or(u64::MAX);
    }
    Ok(deleted)
}

/// A `runs` row as read.
type RawRun = (i64, String, String, i64, Option<i64>, i64, Option<i64>);

fn run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawRun> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
    ))
}

fn to_run(v: RawRun) -> Result<RunRow, HistoryError> {
    Ok(RunRow {
        n: uint(v.0)?,
        run_id: v.1,
        status: v.2,
        start_wall: uint(v.3)?,
        end_wall: v.4.map(uint).transpose()?,
        start_t: uint(v.5)?,
        end_t: v.6.map(uint).transpose()?,
    })
}

/// The newest `limit` runs before `before` (by arrival), newest first,
/// and whether older ones exist. A `before` past any stored number is the
/// newest page.
pub(crate) fn runs(
    conn: &Connection,
    before: Option<u64>,
    limit: usize,
) -> Result<(Vec<RunRow>, bool), HistoryError> {
    let newest = i64::MAX.unsigned_abs();
    let before = int(before.unwrap_or(newest).min(newest))?;
    let mut q = conn.prepare_cached(
        "SELECT n, run_id, status, start_wall, end_wall, start_t, end_t FROM runs
         WHERE n < ?1 ORDER BY n DESC LIMIT ?2",
    )?;
    let take = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
    let mut out = q
        .query_map(params![before, take], run_row)?
        .map(|r| to_run(r?))
        .collect::<Result<Vec<_>, _>>()?;
    let more = out.len() > limit;
    out.truncate(limit);
    Ok((out, more))
}

/// The run `run_id`, if the store knows it.
pub(crate) fn run(conn: &Connection, run_id: &str) -> Result<Option<RunRow>, HistoryError> {
    conn.prepare_cached(
        "SELECT n, run_id, status, start_wall, end_wall, start_t, end_t FROM runs WHERE run_id = ?1",
    )?
    .query_row([run_id], run_row)
    .optional()?
    .map(to_run)
    .transpose()
}

/// Whether `account` has rows of `run_id`, or the store knows the run.
pub(crate) fn knows(conn: &Connection, account: u32, run_id: &str) -> Result<bool, HistoryError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE run_id = ?2)
             OR EXISTS(SELECT 1 FROM account_runs WHERE account = ?1 AND run_id = ?2)",
        params![account, run_id],
        |r| r.get(0),
    )?)
}

fn wide_i(s: &str) -> Result<i128, HistoryError> {
    s.parse()
        .map_err(|_| HistoryError::Corrupt(format!("{s} is not an amount")))
}

/// `account`'s fills of `run_id` from `acct_seq` `from` on, at most
/// `limit`, with its ADL closes when `adl`.
pub(crate) fn fills(
    conn: &Connection,
    account: u32,
    run_id: &str,
    from: u64,
    limit: usize,
    adl: bool,
) -> Result<FillPage, HistoryError> {
    let (latest, pruned): (u64, u64) = conn
        .prepare_cached(
            "SELECT latest, pruned FROM account_runs WHERE account = ?1 AND run_id = ?2",
        )?
        .query_row(params![account, run_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .optional()?
        .map(|(l, p)| Ok::<_, HistoryError>((uint(l)?, uint(p)?)))
        .transpose()?
        .unwrap_or((0, 0));
    let from_kept = if pruned > 0 && from <= pruned {
        pruned + 1
    } else {
        from
    };
    let mut q = conn.prepare_cached(
        "SELECT seq, idx, acct_seq, t, kind, symbol, side, liquidity, price, qty, fee, realised,
                report
         FROM fills WHERE account = ?1 AND run_id = ?2 AND acct_seq >= ?3
           AND (?4 OR kind = 'fill')
         ORDER BY acct_seq LIMIT ?5",
    )?;
    let take = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
    let mut rows = q
        .query_map(
            params![
                account,
                run_id,
                int(from_kept.min(i64::MAX.unsigned_abs()))?,
                adl,
                take
            ],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, String>(11)?,
                    r.get::<_, String>(12)?,
                ))
            },
        )?
        .map(|r| {
            let v = r?;
            Ok(FillRow {
                account,
                seq: uint(v.0)?,
                index: u32::try_from(v.1)
                    .map_err(|_| HistoryError::Corrupt(format!("index {}", v.1)))?,
                acct_seq: uint(v.2)?,
                t: uint(v.3)?,
                kind: v.4,
                symbol: v.5,
                side: v.6,
                liquidity: v.7,
                price: v
                    .8
                    .map(|p| {
                        p.parse::<u128>()
                            .map_err(|_| HistoryError::Corrupt(format!("{p} is not a price")))
                    })
                    .transpose()?,
                qty: uint(v.9)?,
                fee: wide_i(&v.10)?,
                realised: wide_i(&v.11)?,
                report: v.12,
            })
        })
        .collect::<Result<Vec<_>, HistoryError>>()?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let through = match rows.last() {
        Some(last) if more => last.acct_seq,
        _ => latest.max(from.saturating_sub(1)),
    };
    Ok(FillPage {
        rows,
        through,
        latest,
        oldest: (pruned > 0 && from <= pruned).then_some(pruned + 1),
    })
}

/// `account`'s cash rows of `run_id`, oldest first.
pub(crate) fn cash(
    conn: &Connection,
    account: u32,
    run_id: &str,
) -> Result<Vec<CashRow>, HistoryError> {
    let mut q = conn.prepare_cached(
        "SELECT seq, idx, kind, symbol, t, lots, price, amount, position_side FROM cash
         WHERE account = ?1 AND run_id = ?2 ORDER BY seq, idx, kind, symbol, position_side",
    )?;
    q.query_map(params![account, run_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
        ))
    })?
    .map(|r| {
        let v = r?;
        Ok(CashRow {
            account,
            seq: uint(v.0)?,
            index: u32::try_from(v.1)
                .map_err(|_| HistoryError::Corrupt(format!("index {}", v.1)))?,
            kind: v.2,
            symbol: v.3,
            position_side: Some(v.8).filter(|s| !s.is_empty()),
            t: uint(v.4)?,
            lots: v.5,
            price: v.6,
            amount: wide_i(&v.7)?,
        })
    })
    .collect()
}
