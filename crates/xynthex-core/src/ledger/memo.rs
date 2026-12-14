//! Memoised pure terms of admission and collateral (XM3-18b).
//!
//! Pre-trade admission recomputes, for every order, the cash and the
//! maximum fee of each resting order of the account and the value and
//! margin of each position, in exact wide arithmetic. Each of those terms is
//! a pure function of its key: the instrument (whose spec and fee schedule
//! never change once listed), the order's price and size, the position, and
//! the published mark, index and margin rates. The memo returns the value
//! the function returned for the same key, so every result is the same bit
//! for bit; it only stops repeating the arithmetic. A table that grows past
//! [`LIMIT`] entries is emptied, which changes no result either.

use crate::ledger::collateral::MarginParams;
use std::cell::RefCell;
use std::collections::BTreeMap;
use xynthex_types::{Decimal, InstrumentId};

/// Entries per table before it is emptied.
pub(crate) const LIMIT: usize = 1 << 16;

/// `(instrument, lots, mark, index)`: the key of a position's margin.
type MarginKey = (InstrumentId, i64, Option<Decimal>, Decimal);

#[derive(Default)]
struct Tables {
    /// `(instrument, price ticks, lots)` to the fill cash.
    cash: BTreeMap<(InstrumentId, u128, u64), i128>,
    /// `(instrument, price ticks, lots, index)` to the maximum fee.
    fee: BTreeMap<(InstrumentId, u128, u64, Decimal), i128>,
    /// `(instrument, lots, price)` to the position value.
    value: BTreeMap<(InstrumentId, i64, Decimal), i128>,
    /// `(instrument, lots, mark, index)` to `(im, mm)`, for `params`.
    margin: BTreeMap<MarginKey, (i128, i128)>,
    params: Option<MarginParams>,
}

/// The memo tables. A clone starts empty, and two memos are always equal:
/// the memo is not part of the ledger's state. The `RefCell` makes
/// `Ledger` `!Sync`: a ledger is used by the one dispatch thread that owns
/// the venue (CORE 2.3), never shared across threads.
#[derive(Default)]
pub(crate) struct Memo(RefCell<Tables>);

impl Clone for Memo {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for Memo {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Memo {}

impl std::fmt::Debug for Memo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Memo")
    }
}

fn get_or<K: Ord, V: Copy, E>(
    table: &mut BTreeMap<K, V>,
    key: K,
    compute: impl FnOnce() -> Result<V, E>,
) -> Result<V, E> {
    if let Some(v) = table.get(&key) {
        return Ok(*v);
    }
    let v = compute()?;
    if table.len() >= LIMIT {
        table.clear();
    }
    table.insert(key, v);
    Ok(v)
}

impl Memo {
    pub(crate) fn cash<E>(
        &self,
        key: (InstrumentId, u128, u64),
        compute: impl FnOnce() -> Result<i128, E>,
    ) -> Result<i128, E> {
        let mut t = self.0.borrow_mut();
        get_or(&mut t.cash, key, compute)
    }

    pub(crate) fn fee<E>(
        &self,
        key: (InstrumentId, u128, u64, Decimal),
        compute: impl FnOnce() -> Result<i128, E>,
    ) -> Result<i128, E> {
        let mut t = self.0.borrow_mut();
        get_or(&mut t.fee, key, compute)
    }

    pub(crate) fn value<E>(
        &self,
        key: (InstrumentId, i64, Decimal),
        compute: impl FnOnce() -> Result<i128, E>,
    ) -> Result<i128, E> {
        let mut t = self.0.borrow_mut();
        get_or(&mut t.value, key, compute)
    }

    pub(crate) fn margin<E>(
        &self,
        params: &MarginParams,
        key: MarginKey,
        compute: impl FnOnce() -> Result<(i128, i128), E>,
    ) -> Result<(i128, i128), E> {
        let mut t = self.0.borrow_mut();
        if t.params.as_ref() != Some(params) {
            t.margin.clear();
            t.params = Some(*params);
        }
        get_or(&mut t.margin, key, compute)
    }
}
