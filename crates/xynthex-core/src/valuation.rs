//! The per-account valuation records under M2 (XM8-22,
//! `docs/design/incremental-valuation.md`): each account's open positions'
//! terms of the collateral view and their sums, kept between price
//! publications so a view costs O(1) plus the positions written since the
//! last one, instead of a fold over every position.
//!
//! A cache, not state: nothing outside the gate reads it, and no output,
//! tape row or hash depends on whether a record was warm. A record is used
//! only when the published marks have not been written since it was taken
//! (the gate's mark-write counter), the index is the one it was taken at
//! and the margin parameters are the ones it was taken with; otherwise
//! the account's record is rebuilt with one fold. A position written since
//! then (a fill, an ADL close, a settlement, a release) comes from the
//! ledger's journal at every sync and is recomputed alone. Each term is the view's own figure and the sums are
//! exact, so a record's answer is the fold's; debug builds compare the
//! two at every read.

use crate::ledger::Ledger;
use crate::ledger::collateral::{MarginParams, PositionTerms, Prices};
use std::collections::{BTreeMap, BTreeSet};
use xynthex_types::{AccountId, Decimal, InstrumentId};

/// One account's terms at the prices of `mark_writes` and `index`.
#[derive(Clone, Default)]
struct Record {
    mark_writes: u128,
    index: Decimal,
    terms: BTreeMap<InstrumentId, PositionTerms>,
    sums: PositionTerms,
    /// Positions written since the terms were taken.
    dirty: BTreeSet<InstrumentId>,
}

/// How the records answered (tests).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ValuationStats {
    /// Views answered from a record, without a rebuild.
    pub(crate) warm: u64,
    /// Records built or rebuilt (a first view, new prices).
    pub(crate) builds: u64,
    /// Positions recomputed alone (written since the record).
    pub(crate) updates: u64,
    /// Views the records left to the fold (an error on the way).
    pub(crate) fallbacks: u64,
}

/// The records of every account viewed under M2.
#[derive(Clone, Default)]
pub(crate) struct ValuationRecords {
    accounts: BTreeMap<AccountId, Record>,
    /// The published marks' writes so far ([`ValuationRecords::mark_written`]).
    mark_writes: u128,
    /// The margin parameters the records were taken at: a call with other
    /// parameters clears them, as the ledger's memo does.
    params: Option<MarginParams>,
    pub(crate) stats: ValuationStats,
}

/// A cache, not state: `Gate`'s `Debug` shows its size only.
impl std::fmt::Debug for ValuationRecords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValuationRecords")
            .field("accounts", &self.accounts.len())
            .finish_non_exhaustive()
    }
}

fn plus(a: PositionTerms, b: PositionTerms) -> Option<PositionTerms> {
    Some(PositionTerms {
        equity: a.equity.checked_add(b.equity)?,
        collateral: a.collateral.checked_add(b.collateral)?,
        im: a.im.checked_add(b.im)?,
        mm: a.mm.checked_add(b.mm)?,
    })
}

fn minus(a: PositionTerms, b: PositionTerms) -> Option<PositionTerms> {
    Some(PositionTerms {
        equity: a.equity.checked_sub(b.equity)?,
        collateral: a.collateral.checked_sub(b.collateral)?,
        im: a.im.checked_sub(b.im)?,
        mm: a.mm.checked_sub(b.mm)?,
    })
}

impl ValuationRecords {
    /// No record.
    pub(crate) const fn new() -> Self {
        Self {
            accounts: BTreeMap::new(),
            mark_writes: 0,
            params: None,
            stats: ValuationStats {
                warm: 0,
                builds: 0,
                updates: 0,
                fallbacks: 0,
            },
        }
    }

    /// Forgets every record: the next view of each account rebuilds it.
    pub(crate) fn clear(&mut self) {
        self.accounts.clear();
    }

    /// A published mark was written or removed: every record is stale.
    pub(crate) const fn mark_written(&mut self) {
        self.mark_writes += 1;
    }

    /// The positions the ledger's journal handed over at a sync.
    pub(crate) fn note(&mut self, positions: &BTreeSet<(AccountId, InstrumentId)>) {
        if self.accounts.is_empty() {
            return;
        }
        for (account, id) in positions {
            if let Some(rec) = self.accounts.get_mut(account) {
                rec.dirty.insert(*id);
            }
        }
    }

    /// The sums of `account`'s position terms at `prices`, from its record
    /// (built or brought up to date first), or `None` where the records do
    /// not answer: the caller then folds, as without them.
    pub(crate) fn sums(
        &mut self,
        ledger: &Ledger,
        account: AccountId,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Option<PositionTerms> {
        if self.params.as_ref() != Some(params) {
            self.accounts.clear();
            self.params = Some(*params);
        }
        let index = prices.index();
        let fresh = self
            .accounts
            .get(&account)
            .is_some_and(|r| r.mark_writes == self.mark_writes && r.index == index);
        let answer = if fresh {
            self.update(ledger, account, prices, params)
        } else {
            self.build(ledger, account, prices, params)
        };
        if answer.is_none() {
            // Whatever failed, the fold says it; the record is dropped.
            self.accounts.remove(&account);
            self.stats.fallbacks += 1;
        }
        answer
    }

    fn build(
        &mut self,
        ledger: &Ledger,
        account: AccountId,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Option<PositionTerms> {
        self.stats.builds += 1;
        let mut rec = Record {
            mark_writes: self.mark_writes,
            index: prices.index(),
            ..Record::default()
        };
        for (id, q) in ledger.account_positions(account) {
            let terms = ledger.position_terms(account, id, q, prices, params).ok()?;
            rec.sums = plus(rec.sums, terms)?;
            rec.terms.insert(id, terms);
        }
        let sums = rec.sums;
        self.accounts.insert(account, rec);
        Some(sums)
    }

    fn update(
        &mut self,
        ledger: &Ledger,
        account: AccountId,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Option<PositionTerms> {
        let rec = self.accounts.get_mut(&account)?;
        for id in std::mem::take(&mut rec.dirty) {
            self.stats.updates += 1;
            if let Some(old) = rec.terms.remove(&id) {
                rec.sums = minus(rec.sums, old)?;
            }
            let q = ledger.position(account, id).q;
            if q != 0 {
                let terms = ledger.position_terms(account, id, q, prices, params).ok()?;
                rec.sums = plus(rec.sums, terms)?;
                rec.terms.insert(id, terms);
            }
        }
        self.stats.warm += 1;
        Some(rec.sums)
    }
}
