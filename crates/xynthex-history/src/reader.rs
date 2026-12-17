//! Reads for REST (`docs/design/history-store.md` section 6): read only
//! connections, never the writer's.

use crate::HistoryError;
use crate::fold::{Bar, IndexBar, LEVELS, NS, bucket};
use crate::store::{dec, int, uint, wide};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// Read connections kept for reuse.
const POOL: usize = 4;

/// What a read sees (`docs/design/history-store.md` section 3.4): the
/// current lineage, or the rows of one segment as written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sel {
    /// The current timeline and the parts of the earlier segments it
    /// continues: a row of a segment is seen when its bucket ends at or
    /// before that segment's cut.
    #[default]
    Lineage,
    /// Every row of one segment, an abandoned timeline's included.
    Segment(u64),
}

impl Sel {
    /// The bound parameter: -1 for the lineage.
    fn param(self) -> i64 {
        match self {
            Self::Lineage => -1,
            Self::Segment(g) => i64::try_from(g).unwrap_or(i64::MAX),
        }
    }
}

/// The selection of a `bars` or `index_bars` row (alias `x`, its
/// segment `g`) by the parameter `?9`.
const SEEN: &str = "((?9 < 0 AND x.t + x.tf * 1000000000 <= g.cut) OR x.seg = ?9)";

/// The largest stored level that divides `tf_s`: the rows a timeframe is
/// folded from.
#[must_use]
pub fn base_of(tf_s: u64) -> u64 {
    LEVELS
        .iter()
        .rev()
        .copied()
        .find(|l| tf_s.is_multiple_of(*l))
        .unwrap_or(1)
}

/// A page of candles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candles {
    /// Oldest first.
    pub bars: Vec<Bar>,
    /// Bars of the range exist before the first.
    pub older: bool,
}

/// A stored gap: the store misses what happened in `[from, to]`, or, for
/// `restart` (a point), the lineage changes timeline there and for
/// `skipped`, nothing was simulated there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    /// Its start, simulated ns.
    pub from: u64,
    /// Its end.
    pub to: u64,
    /// `overflow`, `crash`, `shutdown`, `resubscribe`, `relisted`,
    /// `retained`, `restart` or `skipped`.
    pub reason: String,
    /// Releases dropped, for an overflow.
    pub releases: u64,
}

/// An instrument the store has seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentRow {
    /// Its listing, as last seen.
    pub listing: crate::Listing,
    /// Its last status.
    pub status: String,
    /// When it took that status.
    pub status_t: u64,
}

/// The REST side's read connections.
#[derive(Debug)]
pub struct Reader {
    path: PathBuf,
    pool: Mutex<Vec<Connection>>,
    sel: Sel,
}

impl Reader {
    /// Readers of the store at `path` (it must exist: the writer creates
    /// it).
    #[must_use]
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            pool: Mutex::new(Vec::new()),
            sel: Sel::Lineage,
        }
    }

    /// Readers of the same store that see `sel`.
    #[must_use]
    pub fn seeing(&self, sel: Sel) -> Self {
        Self {
            path: self.path.clone(),
            pool: Mutex::new(Vec::new()),
            sel,
        }
    }

    /// The current segment: the one the writer writes.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn segment(&self) -> Result<u64, HistoryError> {
        self.with(|c| {
            let g: i64 = c.query_row("SELECT MAX(seg) FROM segments", [], |r| r.get(0))?;
            uint(g)
        })
    }

    fn with<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, HistoryError>,
    ) -> Result<T, HistoryError> {
        let held = self
            .pool
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        let conn = match held {
            Some(c) => c,
            None => {
                let c = Connection::open_with_flags(
                    &self.path,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                c.busy_timeout(Duration::from_secs(5))?;
                c
            }
        };
        let out = f(&conn);
        let mut pool = self.pool.lock().unwrap_or_else(PoisonError::into_inner);
        if pool.len() < POOL {
            pool.push(conn);
        }
        out
    }

    /// The newest `limit` candles of `symbol` at `tf_s` (a multiple of a
    /// stored level) whose start is in `[from, to)`.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn candles(
        &self,
        symbol: &str,
        tf_s: u64,
        from: u64,
        to: u64,
        limit: usize,
    ) -> Result<Candles, HistoryError> {
        let sel = self.sel;
        self.with(|c| {
            let (from, to) = extent(c, sel, from, to)?;
            candles(c, sel, symbol, tf_s, from, to, limit)
        })
    }

    /// The fold of `symbol`'s stored trades in `[from, to)`, where `from`
    /// is aligned to `tf_s`: the part of one `tf_s` bar the store holds.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn partial(
        &self,
        symbol: &str,
        tf_s: u64,
        from: u64,
        to: u64,
    ) -> Result<Option<Bar>, HistoryError> {
        let sel = self.sel;
        self.with(|c| partial(c, sel, symbol, tf_s, from, to))
    }

    /// The newest `limit` index candles at `tf_s` starting in `[from, to)`.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn index(
        &self,
        tf_s: u64,
        from: u64,
        to: u64,
        limit: usize,
    ) -> Result<(Vec<IndexBar>, bool), HistoryError> {
        let sel = self.sel;
        self.with(|c| {
            let (from, to) = extent(c, sel, from, to)?;
            index(c, sel, tf_s, from, to, limit)
        })
    }

    /// The store knows `symbol` in what this reader sees: listed, or with
    /// bars.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn knows(&self, symbol: &str) -> Result<bool, HistoryError> {
        let sel = self.sel;
        self.with(|c| {
            Ok(c.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM instruments x JOIN segments g ON g.seg = x.seg
                       WHERE x.symbol = ?1
                         AND ((?9 < 0 AND x.listed_t < g.cut) OR x.seg = ?9))
                     OR EXISTS(SELECT 1 FROM bars x JOIN segments g ON g.seg = x.seg
                       WHERE x.symbol = ?1 AND {SEEN})"
                ),
                params_9(&[&symbol], sel),
                |r| r.get(0),
            )?)
        })
    }

    /// Every instrument the store holds.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn instruments(&self) -> Result<Vec<InstrumentRow>, HistoryError> {
        self.with(instruments)
    }

    /// The newest `limit` runs the store knows before the run numbered
    /// `before` (all when `None`), newest first, and whether older ones
    /// exist.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn runs(
        &self,
        before: Option<u64>,
        limit: usize,
    ) -> Result<(Vec<crate::RunRow>, bool), HistoryError> {
        self.with(|c| crate::account::runs(c, before, limit))
    }

    /// The run `run_id`, if the store knows it.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn run(&self, run_id: &str) -> Result<Option<crate::RunRow>, HistoryError> {
        self.with(|c| crate::account::run(c, run_id))
    }

    /// Whether the store knows run `run_id`, or holds rows of `account`
    /// of it.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn knows_run(&self, account: u32, run_id: &str) -> Result<bool, HistoryError> {
        self.with(|c| crate::account::knows(c, account, run_id))
    }

    /// A page of `account`'s fills of run `run_id` from store position
    /// (`acctSeq`) `from` on, at most `limit`, its ADL closes too when
    /// `adl`.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn fills(
        &self,
        account: u32,
        run_id: &str,
        from: u64,
        limit: usize,
        adl: bool,
    ) -> Result<crate::FillPage, HistoryError> {
        self.with(|c| crate::account::fills(c, account, run_id, from, limit, adl))
    }

    /// `account`'s funding payments and settlements of run `run_id`,
    /// oldest first.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn cash(&self, account: u32, run_id: &str) -> Result<Vec<crate::CashRow>, HistoryError> {
        self.with(|c| crate::account::cash(c, account, run_id))
    }

    /// The gaps that overlap `[from, to)`.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn gaps(&self, from: u64, to: u64) -> Result<Vec<Gap>, HistoryError> {
        let sel = self.sel;
        self.with(|c| gaps(c, sel, from, to))
    }
}

/// A read of one segment within its rows' time extent (its first day,
/// where the straddling folds start, to its end): rows of other
/// segments outside it are never scanned. The lineage reads `[from, to)`.
fn extent(conn: &Connection, sel: Sel, from: u64, to: u64) -> Result<(u64, u64), HistoryError> {
    let Sel::Segment(g) = sel else {
        return Ok((from, to));
    };
    let span: Option<(i64, i64)> = conn
        .query_row(
            "SELECT start_t, end_t FROM segments WHERE seg = ?1",
            [i64::try_from(g).unwrap_or(i64::MAX)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((start, end)) = span else {
        return Ok((0, 0));
    };
    let lo = bucket(uint(start)?, 86_400);
    let hi = uint(end)?.saturating_add(1);
    Ok((from.max(lo), to.min(hi).max(from.max(lo))))
}

/// `head` as `?1`.. and the selection as `?9`.
fn params_9<'a>(
    head: &[&'a dyn rusqlite::ToSql],
    sel: Sel,
) -> rusqlite::ParamsFromIter<Vec<Box<dyn rusqlite::ToSql + 'a>>> {
    let mut all: Vec<Box<dyn rusqlite::ToSql + 'a>> = Vec::with_capacity(9);
    for h in head {
        all.push(Box::new(*h));
    }
    while all.len() < 8 {
        all.push(Box::new(rusqlite::types::Null));
    }
    all.push(Box::new(sel.param()));
    rusqlite::params_from_iter(all)
}

/// `u64` bounds as stored integers, `to` capped.
fn bounds(from: u64, to: u64) -> Result<(i64, i64), HistoryError> {
    /// The largest stored integer.
    const MAX: u64 = 9_223_372_036_854_775_807;
    Ok((int(from.min(MAX))?, int(to.min(MAX))?))
}

/// A `bars` row as read: `t`, the prices, volume, `pq`, trades.
type BarRow = (i64, i64, i64, i64, i64, i64, String, i64);

fn bar_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<BarRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
    ))
}

fn to_bar(v: BarRow) -> Result<Bar, HistoryError> {
    Ok(Bar {
        t: uint(v.0)?,
        open: uint(v.1)?,
        high: uint(v.2)?,
        low: uint(v.3)?,
        close: uint(v.4)?,
        volume: uint(v.5)?,
        pq: wide(&v.6)?,
        trades: uint(v.7)?,
    })
}

/// `symbol`'s rows at level `tf` with `t` in `[from, to)`, oldest first.
pub(crate) fn bars_between(
    conn: &Connection,
    sel: Sel,
    symbol: &str,
    tf: u64,
    from: u64,
    to: u64,
) -> Result<Vec<Bar>, HistoryError> {
    let (f, t) = bounds(from, to)?;
    let mut q = conn.prepare_cached(&format!(
        "SELECT x.t, x.open, x.high, x.low, x.close, x.volume, x.pq, x.trades
         FROM bars x JOIN segments g ON g.seg = x.seg
         WHERE x.symbol = ?1 AND x.tf = ?2 AND x.t >= ?3 AND x.t < ?4 AND {SEEN}
         ORDER BY x.t"
    ))?;
    let rows = q.query_map(params_9(&[&symbol, &int(tf)?, &f, &t], sel), bar_row)?;
    rows.map(|r| to_bar(r?)).collect()
}

/// Index rows at level `tf` with `t` in `[from, to)`, oldest first.
pub(crate) fn index_between(
    conn: &Connection,
    sel: Sel,
    tf: u64,
    from: u64,
    to: u64,
) -> Result<Vec<IndexBar>, HistoryError> {
    let (f, t) = bounds(from, to)?;
    let mut q = conn.prepare_cached(&format!(
        "SELECT x.t, x.open, x.high, x.low, x.close
         FROM index_bars x JOIN segments g ON g.seg = x.seg
         WHERE x.tf = ?1 AND x.t >= ?2 AND x.t < ?3 AND {SEEN} ORDER BY x.t"
    ))?;
    let rows = q.query_map(params_9(&[&int(tf)?, &f, &t], sel), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    rows.map(|r| {
        let (t, o, h, l, c) = r?;
        Ok(IndexBar {
            t: uint(t)?,
            open: dec(&o)?,
            high: dec(&h)?,
            low: dec(&l)?,
            close: dec(&c)?,
        })
    })
    .collect()
}

/// The row range of the buckets starting in `[from, to)`.
fn row_range(tf_s: u64, from: u64, to: u64) -> (u64, u64) {
    let lo = bucket(from, tf_s);
    let lo = if lo < from {
        lo.saturating_add(tf_s * NS)
    } else {
        lo
    };
    let hi = if to == 0 {
        0
    } else {
        bucket(to - 1, tf_s).saturating_add(tf_s * NS)
    };
    (lo, hi)
}

fn candles(
    conn: &Connection,
    sel: Sel,
    symbol: &str,
    tf_s: u64,
    from: u64,
    to: u64,
    limit: usize,
) -> Result<Candles, HistoryError> {
    let base = base_of(tf_s);
    let (lo, hi) = row_range(tf_s, from, to);
    let (f, t) = bounds(lo, hi)?;
    let mut q = conn.prepare_cached(&format!(
        "SELECT x.t, x.open, x.high, x.low, x.close, x.volume, x.pq, x.trades
         FROM bars x JOIN segments g ON g.seg = x.seg
         WHERE x.symbol = ?1 AND x.tf = ?2 AND x.t >= ?3 AND x.t < ?4 AND {SEEN}
         ORDER BY x.t DESC"
    ))?;
    let mut rows = q.query(params_9(&[&symbol, &int(base)?, &f, &t], sel))?;
    // Newest first: fold backwards, stop at the bucket past `limit`.
    let mut out: Vec<Bar> = Vec::new();
    let mut older = false;
    while let Some(r) = rows.next()? {
        let b = to_bar(bar_row(r)?)?;
        let start = bucket(b.t, tf_s);
        match out.last_mut() {
            Some(last) if last.t == start => {
                // `b` is earlier than the bar held: it comes first.
                let mut earlier = Bar { t: start, ..b };
                earlier.merge(last);
                *last = earlier;
            }
            _ => {
                if out.len() == limit {
                    older = true;
                    break;
                }
                out.push(Bar { t: start, ..b });
            }
        }
    }
    out.reverse();
    Ok(Candles { bars: out, older })
}

fn partial(
    conn: &Connection,
    sel: Sel,
    symbol: &str,
    tf_s: u64,
    from: u64,
    to: u64,
) -> Result<Option<Bar>, HistoryError> {
    // `from` is aligned to every level up to `base_of(tf_s)`: whole
    // coarse rows first, then finer ones up to `to`.
    let mut cur = from;
    let mut out: Option<Bar> = None;
    for level in LEVELS.iter().rev().copied().filter(|l| *l <= base_of(tf_s)) {
        let end = bucket(to, level).max(cur);
        for b in bars_between(conn, sel, symbol, level, cur, end)? {
            match &mut out {
                Some(o) => o.merge(&b),
                None => out = Some(Bar { t: from, ..b }),
            }
        }
        cur = end;
    }
    Ok(out)
}

fn index(
    conn: &Connection,
    sel: Sel,
    tf_s: u64,
    from: u64,
    to: u64,
    limit: usize,
) -> Result<(Vec<IndexBar>, bool), HistoryError> {
    let base = base_of(tf_s);
    let (lo, hi) = row_range(tf_s, from, to);
    let (f, t) = bounds(lo, hi)?;
    let mut q = conn.prepare_cached(&format!(
        "SELECT x.t, x.open, x.high, x.low, x.close
         FROM index_bars x JOIN segments g ON g.seg = x.seg
         WHERE x.tf = ?1 AND x.t >= ?2 AND x.t < ?3 AND {SEEN} ORDER BY x.t DESC"
    ))?;
    let mut rows = q.query(params_9(&[&int(base)?, &f, &t], sel))?;
    let mut out: Vec<IndexBar> = Vec::new();
    let mut older = false;
    while let Some(r) = rows.next()? {
        let b = IndexBar {
            t: uint(r.get(0)?)?,
            open: dec(&r.get::<_, String>(1)?)?,
            high: dec(&r.get::<_, String>(2)?)?,
            low: dec(&r.get::<_, String>(3)?)?,
            close: dec(&r.get::<_, String>(4)?)?,
        };
        let start = bucket(b.t, tf_s);
        match out.last_mut() {
            Some(last) if last.t == start => {
                let mut earlier = IndexBar { t: start, ..b };
                earlier.merge(last);
                *last = earlier;
            }
            _ => {
                if out.len() == limit {
                    older = true;
                    break;
                }
                out.push(IndexBar { t: start, ..b });
            }
        }
    }
    out.reverse();
    Ok((out, older))
}

fn instruments(conn: &Connection) -> Result<Vec<InstrumentRow>, HistoryError> {
    let mut q = conn.prepare_cached(
        // Per symbol its newest listing the lineage shows; a status its
        // segment's cut hides (a later timeline's) reads as the listing's.
        "SELECT x.symbol, x.kind, x.underlying, x.quote, x.expiry, x.strike, x.put_call,
                x.tick, x.lot, x.contract_size, x.listed_t,
                CASE WHEN x.status_t < g.cut THEN x.status ELSE 'Active' END,
                CASE WHEN x.status_t < g.cut THEN x.status_t ELSE x.listed_t END,
                x.last_id, x.settlement, x.min_qty, x.max_qty, x.fee_schedule,
                x.listing_time, x.settlement_window
         FROM instruments x JOIN segments g ON g.seg = x.seg
         WHERE x.listed_t < g.cut
           AND x.seg = (SELECT MAX(y.seg) FROM instruments y JOIN segments h ON h.seg = y.seg
                        WHERE y.symbol = x.symbol AND y.listed_t < h.cut)
         ORDER BY x.symbol",
    )?;
    let mut rows = q.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(13)?;
        let strike: Option<String> = r.get(5)?;
        let window: Option<i64> = r.get(19)?;
        out.push(InstrumentRow {
            listing: crate::Listing {
                symbol: r.get(0)?,
                kind: r.get(1)?,
                underlying: r.get(2)?,
                quote: r.get(3)?,
                expiry: uint(r.get(4)?)?,
                strike: strike.as_deref().map(dec).transpose()?,
                put_call: r.get(6)?,
                tick: r.get(7)?,
                lot: r.get(8)?,
                contract_size: r.get(9)?,
                settlement: r.get(14)?,
                min_qty: uint(r.get(15)?)?,
                max_qty: uint(r.get(16)?)?,
                fee_schedule: u32::try_from(r.get::<_, i64>(17)?)
                    .map_err(|_| HistoryError::Corrupt("a fee schedule id".into()))?,
                listing_time: uint(r.get(18)?)?,
                settlement_window: window.map(uint).transpose()?,
                t: uint(r.get(10)?)?,
                id: u32::try_from(id).map_err(|_| HistoryError::Corrupt(format!("id {id}")))?,
            },
            status: r.get(11)?,
            status_t: uint(r.get(12)?)?,
        });
    }
    Ok(out)
}

fn gaps(conn: &Connection, sel: Sel, from: u64, to: u64) -> Result<Vec<Gap>, HistoryError> {
    let (f, t) = bounds(from, to)?;
    // An earlier segment's gaps up to its cut, clipped there.
    let mut q = conn.prepare_cached(
        "SELECT x.t_from, MIN(x.t_to, g.cut), x.reason, x.releases
         FROM gaps x JOIN segments g ON g.seg = x.seg
         WHERE x.t_from < ?2
           AND ((?9 < 0 AND x.t_from < g.cut AND MIN(x.t_to, g.cut) >= ?1)
                OR (x.seg = ?9 AND x.t_to >= ?1))
         ORDER BY x.t_from, x.seg",
    )?;
    let rows = q.query_map(params_9(&[&f, &t], sel), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    rows.map(|r| {
        let (a, b, reason, n) = r?;
        Ok(Gap {
            from: uint(a)?,
            to: uint(b)?,
            reason,
            releases: uint(n)?,
        })
    })
    .collect()
}
