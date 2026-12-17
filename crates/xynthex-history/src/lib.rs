//! The persistent market history store (XM9-M1b,
//! `docs/design/history-store.md`): bars at 1 s, 1 m, 1 h and 1 d, index
//! bars, funding records, settlements and every instrument listed, keyed
//! by symbol and absolute simulated time, in one SQLite file in WAL mode.
//!
//! It is fed with the history feed's releases by the edge's REST view
//! through [`spawn`]: a bounded channel to a writer thread, so the view
//! never waits on disk. It is outside the core and every hash: every row
//! can be rebuilt from the run directories' tapes.

mod account;
mod fold;
mod reader;
mod schema;
mod store;
mod writer;

pub use account::{ACCOUNT_ROWS, AccountItem, CashRow, FillPage, FillRow, RunRow};
pub use fold::{Bar, IndexBar, LEVELS, NS, bucket, fold, fold_index};
pub use reader::{Candles, Gap, InstrumentRow, Reader, Sel, base_of};
pub use store::Store;
pub use writer::{HistorySender, WriterHandle, spawn};

use rust_decimal::Decimal;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// True when no store is at `path`, or it holds no row (a rebuild's
/// target).
///
/// # Errors
///
/// The file cannot be read.
pub fn is_empty(path: &std::path::Path) -> Result<bool, HistoryError> {
    if !path.exists() {
        return Ok(true);
    }
    let conn = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    if schema::version(&conn)?.is_none() {
        let tables: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get(0))?;
        return Ok(tables == 0);
    }
    let rows: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bars) OR EXISTS(SELECT 1 FROM instruments)
           OR EXISTS(SELECT 1 FROM index_bars) OR EXISTS(SELECT 1 FROM gaps)",
        [],
        |r| r.get(0),
    )?;
    Ok(!rows)
}

/// A history store failure.
#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    /// SQLite refused an operation.
    #[error("history store: {0}")]
    Sql(#[from] rusqlite::Error),
    /// The file was written by another schema version.
    #[error("history store: schema version {found}, this build reads {expected}")]
    Schema {
        /// The file's version.
        found: String,
        /// This build's.
        expected: u32,
    },
    /// A value stored could not be read back.
    #[error("history store: {0}")]
    Corrupt(String),
    /// `PRAGMA quick_check` found the file damaged.
    #[error("history store: quick_check: {0}")]
    Damaged(String),
}

impl HistoryError {
    /// A sign that the file itself is damaged or not a database (section
    /// 8): only then is it set aside. Every other error (busy, IO, a full
    /// disk, a bad path, another schema) leaves the file as it is.
    #[must_use]
    pub fn is_corruption(&self) -> bool {
        match self {
            Self::Damaged(_) => true,
            Self::Sql(rusqlite::Error::SqliteFailure(e, _)) => matches!(
                e.code,
                rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
            ),
            _ => false,
        }
    }
}

/// One market event of a release, as the store keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// An instrument was listed.
    Listed(Box<Listing>),
    /// An instrument's status changed.
    Status {
        /// Its symbol.
        symbol: String,
        /// Its status, as the wire names it (`Active`, `Halted`, ...).
        status: String,
        /// The time of the change.
        t: u64,
    },
    /// A trade.
    Trade {
        /// The instrument's symbol.
        symbol: String,
        /// The trade's event time, simulated ns.
        t: u64,
        /// Ticks.
        price: u128,
        /// Lots.
        qty: u64,
    },
    /// An index value.
    Index {
        /// Its time.
        t: u64,
        /// The value.
        value: Decimal,
    },
    /// A funding record of a perpetual.
    Funding {
        /// The perpetual's symbol.
        symbol: String,
        /// Its time.
        t: u64,
        /// The rate.
        rate: Decimal,
        /// The premium.
        premium: Decimal,
        /// The interest.
        interest: Decimal,
        /// The mark.
        mark: Decimal,
    },
    /// An expiry's settlement price.
    Settlement {
        /// The expiry instant.
        expiry: u64,
        /// When the price was published.
        t: u64,
        /// The price.
        price: Decimal,
    },
    /// Releases this feed's view never handed over (it resubscribed from
    /// a fresh snapshot): a `resubscribe` gap over `[from, to]`.
    Lost {
        /// The last release the view applied before.
        from: u64,
        /// The snapshot's release instant.
        to: u64,
    },
}

/// An instrument's listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// Its symbol: the key.
    pub symbol: String,
    /// `Spot`, `Future`, `Perpetual` or `Option`.
    pub kind: String,
    /// The underlying asset.
    pub underlying: String,
    /// The quote asset.
    pub quote: String,
    /// The expiry instant, 0 for none.
    pub expiry: u64,
    /// The strike, for an option.
    pub strike: Option<Decimal>,
    /// `Call` or `Put` for an option, `None` otherwise.
    pub put_call: String,
    /// The tick, a published decimal.
    pub tick: String,
    /// The lot.
    pub lot: String,
    /// The contract size.
    pub contract_size: String,
    /// The settlement asset.
    pub settlement: String,
    /// The smallest order, lots.
    pub min_qty: u64,
    /// The largest order, lots.
    pub max_qty: u64,
    /// The fee schedule's id.
    pub fee_schedule: u32,
    /// A dated instrument's listing time (its terms), 0 for none.
    pub listing_time: u64,
    /// A dated instrument's settlement window, ns.
    pub settlement_window: Option<u64>,
    /// The listing's time.
    pub t: u64,
    /// The run's instrument id.
    pub id: u32,
}

impl Listing {
    /// Options keep their bars shorter (the retention of the design's
    /// section 5).
    #[must_use]
    pub fn is_option(&self) -> bool {
        self.kind == "Option"
    }
}

/// One release of the history feed: its events in release order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The run that released it.
    pub run_id: String,
    /// The run's start instant, simulated ns.
    pub run_start: u64,
    /// The release instant.
    pub release_t: u64,
    /// Its events.
    pub events: Vec<Event>,
}

/// How long each kind of row is kept, in simulated seconds; `None` keeps
/// it for ever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// 1 s bars of spot, perpetuals and futures, and 1 s index bars.
    pub linear_1s: Option<u64>,
    /// 1 s bars of options.
    pub option_1s: Option<u64>,
    /// 1 m bars of spot, perpetuals and futures, and 1 m index bars.
    pub linear_1m: Option<u64>,
    /// 1 m bars of options, past their expiry.
    pub option_1m_after_expiry: Option<u64>,
    /// Fill rows, and cash rows, kept per account across runs (a count,
    /// not seconds): past it the oldest go.
    pub account_rows: Option<u64>,
}

/// One day in seconds.
const DAY_S: u64 = 86_400;

impl Default for Retention {
    fn default() -> Self {
        Self {
            linear_1s: Some(30 * DAY_S),
            option_1s: Some(3 * DAY_S),
            linear_1m: None,
            option_1m_after_expiry: Some(90 * DAY_S),
            account_rows: Some(ACCOUNT_ROWS),
        }
    }
}

/// The store's settings (`history` in the serve config).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The SQLite file.
    pub path: PathBuf,
    /// Releases the channel holds before the view drops one.
    pub queue: usize,
    /// What is kept.
    pub retention: Retention,
    /// Restart gaps in a row before the status warns (time going back at
    /// every run: soft continuity is off).
    pub restart_warn: u64,
    /// Wall ms between commits.
    pub commit_ms: u64,
    /// Releases between commits at most.
    pub commit_releases: u64,
    /// Wall ms the writer waits for a lock another process holds before
    /// it gives up (`busy_timeout`).
    pub busy_ms: u64,
    /// The time a retention step may take, ms (200): the writer is held
    /// about this long at most by one (it ends after the batch past it).
    pub retention_step_ms: u64,
}

impl Settings {
    /// The defaults for a store at `path`.
    #[must_use]
    pub fn at(path: PathBuf) -> Self {
        Self {
            path,
            queue: 65_536,
            retention: Retention::default(),
            restart_warn: 3,
            commit_ms: 250,
            commit_releases: 1_000,
            busy_ms: 5_000,
            retention_step_ms: 200,
        }
    }
}

/// Releases the view dropped and the writer has not yet placed as a gap:
/// the release instants of the first and the last, and how many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drops {
    /// The first dropped release's instant.
    pub first: u64,
    /// The last dropped release's instant.
    pub last: u64,
    /// Releases dropped.
    pub n: u64,
}

/// What the writer reports, shared with the status.
#[derive(Debug, Default)]
pub struct Status {
    /// The store opened: its routes answer (503 otherwise).
    pub opened: AtomicBool,
    /// Dropped releases not yet recorded as a gap.
    pub drops: Mutex<Option<Drops>>,
    /// The history feed's view applied the run's `Sealed`: every release
    /// of the run reached the channel.
    pub sealed: AtomicBool,
    /// Set when the run ended before the view applied `Sealed`: the run's
    /// end instant, recorded as a `shutdown` gap from the store's end.
    pub cut_at: AtomicU64,
    /// Releases written.
    pub written: AtomicU64,
    /// Releases the view dropped on a full channel.
    pub dropped: AtomicU64,
    /// Account items (fills, cash rows, run marks) dropped on a full
    /// channel: those rows are missing from the store.
    pub account_dropped: AtomicU64,
    /// Trades left out (out of order, or a price above `u64` ticks).
    pub skipped: AtomicU64,
    /// Restart gaps in a row.
    pub restart_streak: AtomicU64,
    /// The streak passed `restart_warn`.
    pub restart_warning: AtomicBool,
    /// Set by [`WriterHandle::close`]: the writer commits what it holds
    /// and closes the store.
    pub stop: AtomicBool,
    /// The writer stopped on an error: its message.
    pub failed: Mutex<Option<String>>,
}

impl Status {
    /// A status of a store that did not open: `failed`, with the error.
    #[must_use]
    pub fn not_opened(e: &HistoryError) -> Self {
        let s = Self::default();
        *s.failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(e.to_string());
        s
    }

    /// Counts a dropped release (`release_t`) for the next gap.
    pub fn drop_release(&self, release_t: u64) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
        let mut d = self
            .drops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *d = Some(match *d {
            Some(p) => Drops {
                first: p.first.min(release_t),
                last: p.last.max(release_t),
                n: p.n + 1,
            },
            None => Drops {
                first: release_t,
                last: release_t,
                n: 1,
            },
        });
    }

    /// Takes the pending drops if every one is before `t` (`None` takes
    /// them whatever their time: the end of the store).
    pub fn take_drops(&self, t: Option<u64>) -> Option<Drops> {
        let mut d = self
            .drops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match (*d, t) {
            (Some(p), Some(t)) if p.last >= t => None,
            _ => d.take(),
        }
    }

    /// The writer's error, if it stopped.
    #[must_use]
    pub fn failure(&self) -> Option<String> {
        self.failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// `ok`, `warning` (time went back at too many runs in a row) or
    /// `failed`, for the status.
    #[must_use]
    pub fn state(&self) -> &'static str {
        if self.failure().is_some() {
            "failed"
        } else if self.restart_warning.load(Ordering::Relaxed) {
            "warning"
        } else {
            "ok"
        }
    }
}
