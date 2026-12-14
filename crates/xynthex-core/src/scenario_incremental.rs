//! Incremental account figures under the scenario rule
//! (`docs/design/margin-incremental.md`), step 1a: the per-account record
//! of what `crate::scenario_margin::legs` reads, kept up to date from the
//! mutation points of the note's section 3, and the oracle that compares
//! it with a fresh `legs()` at every evaluation site.
//!
//! **The hooks.** The ledger's positions and the order table's entries are
//! `crate::dirty::Journaled` maps: every write marks its key, and there
//! is no other way to write them. The venue tells the gate which marks and
//! scenario values it wrote (`PmRecords::mark_changed`). The index is
//! read at evaluation, so it needs no hook. Each evaluation site drains the
//! journals first (`PmRecords::sync`).
//!
//! **The record.** Per account: its non-spot positions, its resting
//! non-spot orders in `OrderId` order (as `check_pm` hands them to the
//! rule), and the mark of every line (an instrument with a position or an
//! order). The figures do not read it yet; the terms come in step 1b.
//!
//! **The oracle.** In debug builds (every test), each evaluation site
//! builds `legs()` from the record and from the ledger and the order table
//! as they are, and asserts the two equal (the same lines, legs, orders and
//! the same error). A missed mutation point fails a test, not a figure.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

use xynthex_types::{AccountId, Decimal, InstrumentId, InstrumentKind, OrderId, Ticks};

use crate::ledger::Ledger;
use crate::ledger::Side;
use crate::ledger::collateral::{OrderRisk, Prices};
use crate::orders::{OrderEntry, OrderTable};

/// Oracle checks run in this process (debug builds), for tests that the
/// oracle ran.
static CHECKS: AtomicU64 = AtomicU64::new(0);

/// The oracle checks run so far in this process: zero in release.
#[must_use]
pub fn oracle_checks() -> u64 {
    CHECKS.load(Ordering::Relaxed)
}

/// A resting order of the account as `check_pm` hands it to the rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OrderRec {
    pub(crate) instrument: InstrumentId,
    pub(crate) buy: bool,
    pub(crate) qty: u64,
    pub(crate) price: Ticks,
}

impl OrderRec {
    /// The order as the rule reads it, if it is one `check_pm` keeps: a
    /// live non-spot order with leaves.
    fn of(ledger: &Ledger, e: &OrderEntry) -> Option<Self> {
        let kind = ledger.instrument_spec(e.instrument)?.spec().kind;
        (kind != InstrumentKind::Spot && e.leaves.0 > 0).then_some(Self {
            instrument: e.instrument,
            buy: e.side == crate::orders::Side::Buy,
            qty: e.leaves.0,
            price: e.limit,
        })
    }

    pub(crate) const fn risk(self) -> OrderRisk {
        OrderRisk {
            instrument: self.instrument,
            side: if self.buy { Side::Buy } else { Side::Sell },
            qty: self.qty,
            price: self.price,
        }
    }
}

/// One account's record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AccountPm {
    /// Non-spot positions, non-zero.
    positions: BTreeMap<InstrumentId, i64>,
    /// Resting non-spot orders with leaves, in `OrderId` order.
    orders: BTreeMap<OrderId, OrderRec>,
    /// The same orders by line, in `OrderId` order.
    by_line: BTreeMap<InstrumentId, BTreeSet<OrderId>>,
    /// The mark of each line, `None` when it has none.
    marks: BTreeMap<InstrumentId, Option<Decimal>>,
}

impl AccountPm {
    /// The position on `id`, in lots (zero if none).
    pub(crate) fn position(&self, id: InstrumentId) -> i64 {
        self.positions.get(&id).copied().unwrap_or(0)
    }

    /// The resting orders on `id`, in `OrderId` order.
    pub(crate) fn orders_on(
        &self,
        id: InstrumentId,
    ) -> impl Iterator<Item = (OrderId, OrderRec)> + '_ {
        self.by_line
            .get(&id)
            .into_iter()
            .flatten()
            .map(|k| (*k, self.orders[k]))
    }

    fn insert_order(&mut self, id: OrderId, o: OrderRec) {
        self.orders.insert(id, o);
        self.by_line.entry(o.instrument).or_default().insert(id);
    }

    fn remove_order(&mut self, id: OrderId) -> Option<OrderRec> {
        let o = self.orders.remove(&id)?;
        if let Some(set) = self.by_line.get_mut(&o.instrument) {
            set.remove(&id);
            if set.is_empty() {
                self.by_line.remove(&o.instrument);
            }
        }
        Some(o)
    }

    /// The resting order `id`, if it is in the record.
    pub(crate) fn order(&self, id: OrderId) -> Option<OrderRec> {
        self.orders.get(&id).copied()
    }

    /// The mark of line `id` (`None` if it has none or is no line).
    pub(crate) fn mark(&self, id: InstrumentId) -> Option<Decimal> {
        self.marks.get(&id).copied().flatten()
    }

    /// True if the account has a line on `id`.
    pub(crate) fn has_line(&self, id: InstrumentId) -> bool {
        self.marks.contains_key(&id)
    }

    /// The instruments the account has a line on.
    pub(crate) fn line_ids(&self) -> BTreeSet<InstrumentId> {
        let mut ids: BTreeSet<InstrumentId> = self.positions.keys().copied().collect();
        ids.extend(self.by_line.keys().copied());
        ids
    }

    /// The resting orders' ids, in `OrderId` order.
    pub(crate) fn order_ids(&self) -> impl Iterator<Item = OrderId> + '_ {
        self.orders.keys().copied()
    }

    /// The positions and orders the rule reads, from the record.
    pub(crate) fn inputs(&self) -> (BTreeMap<InstrumentId, i64>, Vec<OrderRisk>) {
        (
            self.positions.clone(),
            self.orders.values().map(|o| o.risk()).collect(),
        )
    }
}

/// The records of every account an evaluation site has read, with the
/// accounts holding a line on each instrument, and the marks written since
/// the last sync.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct PmRecords {
    records: BTreeMap<AccountId, AccountPm>,
    /// The account of every order in a record, for a removed order.
    owners: BTreeMap<OrderId, AccountId>,
    holders: BTreeMap<InstrumentId, BTreeSet<AccountId>>,
    marks_dirty: BTreeSet<InstrumentId>,
    /// The terms of each record's lines (step 1b), kept current from it.
    figs: BTreeMap<AccountId, crate::scenario_terms::Figures>,
    pub(crate) stats: PmStats,
}

/// Counters of the records' figures, for the tests and the remeasure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PmStats {
    /// Figures built from scratch.
    pub builds: u64,
    /// Of those, rebuilt because a line needed a larger `K*`.
    pub rescales: u64,
    /// The oracle's counts (debug builds).
    pub oracle: crate::scenario_terms::OracleStats,
}

/// A cache, not state: `Gate`'s `Debug` shows its size only.
impl std::fmt::Debug for PmRecords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PmRecords")
            .field("accounts", &self.records.len())
            .finish_non_exhaustive()
    }
}

impl PmRecords {
    /// No record.
    pub(crate) const fn new() -> Self {
        Self {
            records: BTreeMap::new(),
            owners: BTreeMap::new(),
            holders: BTreeMap::new(),
            marks_dirty: BTreeSet::new(),
            figs: BTreeMap::new(),
            stats: PmStats {
                builds: 0,
                rescales: 0,
                oracle: crate::scenario_terms::OracleStats {
                    answered: 0,
                    fallbacks: 0,
                    outside: 0,
                },
            },
        }
    }

    /// The mark or the scenario values of `id` were written.
    pub(crate) fn mark_changed(&mut self, id: InstrumentId) {
        self.marks_dirty.insert(id);
    }

    /// Forgets every record (the rule changed).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Applies every write since the last sync: the ledger's positions and
    /// the table's orders journals, and the marks noted. Called at every
    /// evaluation site before it reads; the journals are drained even with
    /// no record, so they stay small.
    pub(crate) fn sync(
        &mut self,
        ledger: &Ledger,
        table: &OrderTable,
        prices: &impl Prices,
        positions: BTreeSet<(AccountId, InstrumentId)>,
        orders: BTreeSet<OrderId>,
    ) {
        let marks = std::mem::take(&mut self.marks_dirty);
        if self.records.is_empty() {
            return;
        }
        let mut touched: BTreeMap<AccountId, BTreeSet<InstrumentId>> = BTreeMap::new();
        for (account, id) in positions {
            let Some(rec) = self.records.get_mut(&account) else {
                continue;
            };
            let spot = ledger
                .instrument_spec(id)
                .is_none_or(|s| s.spec().kind == InstrumentKind::Spot);
            let q = ledger.position(account, id).q;
            if spot || q == 0 {
                rec.positions.remove(&id);
            } else {
                rec.positions.insert(id, q);
            }
            touched.entry(account).or_default().insert(id);
        }
        for id in orders {
            let live = table.get(id);
            let account = live
                .map(|e| e.account)
                .or_else(|| self.owners.get(&id).copied());
            let Some(account) = account else {
                continue;
            };
            let Some(rec) = self.records.get_mut(&account) else {
                continue;
            };
            let lines = touched.entry(account).or_default();
            if let Some(old) = rec.remove_order(id) {
                lines.insert(old.instrument);
                self.owners.remove(&id);
            }
            if let Some(now) = live.and_then(|e| OrderRec::of(ledger, e)) {
                lines.insert(now.instrument);
                rec.insert_order(id, now);
                self.owners.insert(id, account);
            }
        }
        for id in marks {
            for account in self.holders.get(&id).into_iter().flatten() {
                touched.entry(*account).or_default().insert(id);
            }
        }
        for (account, ids) in touched {
            let Some(rec) = self.records.get_mut(&account) else {
                continue;
            };
            if let Some(f) = self.figs.get_mut(&account) {
                f.touch(ids.iter().copied());
            }
            let lines = rec.line_ids();
            for id in ids {
                if lines.contains(&id) {
                    rec.marks.insert(id, prices.mark(id));
                    self.holders.entry(id).or_default().insert(account);
                } else {
                    rec.marks.remove(&id);
                    if let Some(h) = self.holders.get_mut(&id) {
                        h.remove(&account);
                        if h.is_empty() {
                            self.holders.remove(&id);
                        }
                    }
                }
            }
        }
    }

    /// The record of `account`, built from the ledger and the table if it
    /// has none.
    pub(crate) fn record(
        &mut self,
        ledger: &Ledger,
        table: &OrderTable,
        prices: &impl Prices,
        account: AccountId,
    ) -> &AccountPm {
        if !self.records.contains_key(&account) {
            let mut rec = AccountPm::default();
            for (id, q) in ledger.account_positions(account) {
                let spot = ledger
                    .instrument_spec(id)
                    .is_none_or(|s| s.spec().kind == InstrumentKind::Spot);
                if !spot {
                    rec.positions.insert(id, q);
                }
            }
            for e in table.iter().filter(|e| e.account == account) {
                if let Some(o) = OrderRec::of(ledger, e) {
                    rec.insert_order(e.id, o);
                    self.owners.insert(e.id, account);
                }
            }
            for id in rec.line_ids() {
                rec.marks.insert(id, prices.mark(id));
                self.holders.entry(id).or_default().insert(account);
            }
            self.records.insert(account, rec);
        }
        &self.records[&account]
    }

    /// `account`'s record and its figures, current: built if absent, the
    /// stale lines recomputed, built anew when a line needs a larger `K*`.
    /// `None` when the figures cannot be represented (the evaluation then
    /// takes today's path).
    pub(crate) fn figures<P: Prices>(
        &mut self,
        env: &crate::scenario_terms::Env<'_, P>,
        table: &OrderTable,
        account: AccountId,
    ) -> (&AccountPm, Option<&crate::scenario_terms::Figures>) {
        self.record(env.ledger, table, env.prices, account);
        self.current(env, account)
            .expect("the record was just built")
    }

    /// `account`'s record, if it has one, and its figures made current
    /// (built if absent, the stale lines recomputed, built anew when a line
    /// needs a larger `K*`). For a site that synced the record already.
    fn current<P: Prices>(
        &mut self,
        env: &crate::scenario_terms::Env<'_, P>,
        account: AccountId,
    ) -> Option<(&AccountPm, Option<&crate::scenario_terms::Figures>)> {
        let rec = self.records.get(&account)?;
        let mut rescaled = false;
        let fresh = match self.figs.get_mut(&account) {
            Some(f) => !f.refresh(env, rec, &mut rescaled),
            None => true,
        };
        if fresh {
            // Section 5.2: dropped, and rebuilt from scratch when the
            // record is back inside the domain; never carried across.
            self.figs.remove(&account);
            self.stats.builds += 1;
            self.stats.rescales += u64::from(rescaled);
            if let Some(f) = crate::scenario_terms::Figures::build(env, rec) {
                self.figs.insert(account, f);
            }
        }
        Some((&self.records[&account], self.figs.get(&account)))
    }

    /// The amended admission figure before its rounding,
    /// `max(D, S) + F + G` of the `im` set, of evaluation `change` (E2, E3
    /// or E4) from `account`'s record, which a site synced already; `None`
    /// where it does not answer (the caller takes today's path).
    pub(crate) fn exact<P: Prices>(
        &mut self,
        env: &crate::scenario_terms::Env<'_, P>,
        account: AccountId,
        change: crate::scenario_terms::Change,
    ) -> Option<Decimal> {
        let (rec, figs) = self.current(env, account)?;
        let figs = figs?;
        let t = figs.terms(env, rec, 0, false, change)?;
        let d = figs.d(env, rec, change)?;
        d.max(t.scenario_loss)
            .checked_add(t.short_option_floor)?
            .checked_add(t.linear_floor)
    }

    /// E1 of `account` from its figures (step 2): the `im` and `mm` terms
    /// of its positions, or `None` where the record does not answer (the
    /// caller takes today's path).
    pub(crate) fn e1<P: Prices>(
        &mut self,
        env: &crate::scenario_terms::Env<'_, P>,
        table: &OrderTable,
        account: AccountId,
    ) -> Option<(
        crate::scenario_exact::SetTerms,
        crate::scenario_exact::SetTerms,
    )> {
        use crate::scenario_terms::Change;
        let (rec, figs) = self.figures(env, table, account);
        let figs = figs?;
        Some((
            figs.terms(env, rec, 0, true, Change::None)?,
            figs.terms(env, rec, 1, true, Change::None)?,
        ))
    }

    /// The oracle of step 1b (debug builds): each evaluation in `changes`
    /// (with `positions_only` for E1) from `account`'s figures equals
    /// today's path.
    pub(crate) fn check_terms<P: Prices>(
        &mut self,
        env: &crate::scenario_terms::Env<'_, P>,
        table: &OrderTable,
        account: AccountId,
        changes: &[(crate::scenario_terms::Change, bool)],
    ) {
        let mut stats = self.stats.oracle;
        let (rec, figs) = self.figures(env, table, account);
        for (change, positions_only) in changes {
            crate::scenario_terms::oracle(
                env,
                figs,
                rec,
                account,
                *change,
                *positions_only,
                &mut stats,
            );
        }
        self.stats.oracle = stats;
    }

    /// The oracle (debug builds): `account`'s record equals what a fresh
    /// read of the ledger, the table and the prices gives, and so do the
    /// legs built from both.
    ///
    /// # Panics
    ///
    /// When they differ: a mutation point was missed.
    pub(crate) fn check(
        &mut self,
        ledger: &Ledger,
        table: &OrderTable,
        prices: &impl Prices,
        account: AccountId,
    ) {
        CHECKS.fetch_add(1, Ordering::Relaxed);
        let rec = self.record(ledger, table, prices, account).clone();
        let mut fresh = Self::default();
        let truth = fresh.record(ledger, table, prices, account);
        assert_eq!(&rec, truth, "the record of account {account} is current");
        let (positions, orders) = rec.inputs();
        let (all, all_orders) = truth.inputs();
        let from_record = crate::scenario_margin::legs(ledger, &positions, &orders, prices);
        let from_ledger = crate::scenario_margin::legs(ledger, &all, &all_orders, prices);
        assert_eq!(
            format!("{from_record:?}"),
            format!("{from_ledger:?}"),
            "the record's legs of account {account} equal a fresh legs()"
        );
        let held = crate::scenario_margin::legs(ledger, &positions, &[], prices);
        let fresh_held = crate::scenario_margin::legs(ledger, &all, &[], prices);
        assert_eq!(
            format!("{held:?}"),
            format!("{fresh_held:?}"),
            "the record's position legs of account {account} equal a fresh legs()"
        );
        // Every other record too: a write missed on another account is
        // caught at once, before a later write of the same key heals it.
        let accounts: Vec<AccountId> = self.records.keys().copied().collect();
        for other in accounts.into_iter().filter(|a| *a != account) {
            let mut fresh = Self::default();
            let truth = fresh.record(ledger, table, prices, other).clone();
            assert_eq!(
                self.records[&other], truth,
                "the record of account {other} is current"
            );
        }
    }
}
