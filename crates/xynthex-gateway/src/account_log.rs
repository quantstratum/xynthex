//! The accounts' fills and cash movements, for the history store (ADR
//! 0026 addendum: fills history).
//!
//! The hub follows every committed output into an [`AccountLog`]: for
//! each external account (one with a report store) it keeps the ledger's
//! positions with the ledger's own functions (ECON 10.3), so each fill and
//! auto-deleveraging close gets its realised PnL (of the leg it moved, for
//! a hedged account: ADR 0028), and it collects the account's funding
//! payments and settlements. A fill's row carries its
//! record of the account's report store (its `acctSeq` and order state),
//! so the history serves the report a client saw. The rows of one input
//! go to an [`AccountSink`] at once, which hands them to the history
//! writer without waiting.
//!
//! Nothing here reaches an ingress item, a record or a hash.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use xynthex_core::ledger::{
    LedgerError, LedgerInput, Legs, Position, PositionSide, Side as LedgerSide,
    apply_adl_to_position, apply_to_position,
};
use xynthex_core::orders::Side;
use xynthex_core::outputs::{CoreOutput, Liquidity};
use xynthex_core::venue::VenueOutput;
use xynthex_types::{
    AccountId, Decimal, InstrumentId, InstrumentKind, SimTime, ValidatedSpec, round_flow,
};

use crate::reports::{Record, SessionDirectory};

/// One fill, or auto-deleveraging close, of an external account.
#[derive(Debug, Clone)]
pub struct FillEntry {
    /// The account.
    pub account: AccountId,
    /// The output's index in its input (`execId` is `seq.index`).
    pub index: u32,
    /// The record of the account's report store, when it was found (a
    /// store that dropped it before the log read it has none).
    pub record: Option<Arc<Record>>,
    /// The instrument.
    pub instrument: InstrumentId,
    /// Its symbol; empty when the spec is not known.
    pub symbol: String,
    /// Its `k_cash`, for rendering the report's `cumCash`.
    pub k_cash: Option<u128>,
    /// `true` for an ADL close.
    pub adl: bool,
    /// The side of the leg (of the close, for an ADL close).
    pub side: Side,
    /// Maker or taker; `None` for an ADL close.
    pub liquidity: Option<Liquidity>,
    /// The price in ticks; `None` for an ADL close.
    pub price: Option<u128>,
    /// Lots.
    pub qty: u64,
    /// The fee, cash quanta.
    pub fee: i128,
    /// The realised PnL of the leg, cash quanta.
    pub realised: i128,
}

/// What moved an account's cash, besides a fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CashKind {
    /// A perpetual's funding payment.
    Funding,
    /// A settlement at expiry.
    Settlement,
    /// A carried position settled at the run change (ADR 0026).
    CarrySettled,
}

impl CashKind {
    /// Its name in the store and on the wire.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Funding => "funding",
            Self::Settlement => "settlement",
            Self::CarrySettled => "carrySettled",
        }
    }
}

/// One cash movement of an external account that is not a fill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CashEntry {
    /// The account.
    pub account: AccountId,
    /// The output's index in its input.
    pub index: u32,
    /// What moved it.
    pub kind: CashKind,
    /// The instrument's symbol.
    pub symbol: String,
    /// The leg settled, for a hedged account's position at its expiry (ADR
    /// 0028): a row per open leg. `None` for a net amount.
    pub leg: Option<PositionSide>,
    /// The position, signed lots: held at the funding, closed by the
    /// settlement.
    pub lots: i64,
    /// A settlement's price; `None` for funding.
    pub price: Option<Decimal>,
    /// The cash moved to the account in quanta (negative: paid). For a leg
    /// what it settled for on its own: with the realised amounts of the
    /// leg's fills it adds up to what the leg earned.
    pub amount: i128,
}

/// The rows of one input.
#[derive(Debug, Clone)]
pub struct AccountRows {
    /// The input.
    pub seq: u64,
    /// Its time.
    pub t: SimTime,
    /// Its fills and ADL closes, in output order.
    pub fills: Vec<FillEntry>,
    /// Its cash movements, in output order.
    pub cash: Vec<CashEntry>,
}

/// Where the hub hands each input's rows: it must not wait.
pub trait AccountSink: Send + std::fmt::Debug {
    /// The rows of one input that has some.
    fn rows(&mut self, rows: AccountRows);
}

/// The accounts' positions and the rows of each input (module docs).
#[derive(Debug)]
pub struct AccountLog {
    sink: Box<dyn AccountSink>,
    specs: BTreeMap<InstrumentId, ValidatedSpec>,
    positions: BTreeMap<(AccountId, InstrumentId), Position>,
    /// The accounts in hedge mode (ADR 0028) and their legs, for the
    /// realised PnL of a fill; the net positions follow as well.
    hedged: BTreeSet<AccountId>,
    legs: BTreeMap<(AccountId, InstrumentId), Legs>,
    /// Per account, the last report store position read.
    read: BTreeMap<AccountId, u64>,
}

impl AccountLog {
    /// A log that hands its rows to `sink`.
    #[must_use]
    pub fn new(sink: Box<dyn AccountSink>) -> Self {
        Self {
            sink,
            specs: BTreeMap::new(),
            positions: BTreeMap::new(),
            hedged: BTreeSet::new(),
            legs: BTreeMap::new(),
            read: BTreeMap::new(),
        }
    }

    /// An instrument listed before the run (no `Listed` output names it).
    pub fn define(&mut self, spec: ValidatedSpec) {
        self.specs.insert(spec.spec().id, spec);
    }

    /// `accounts` start the run in hedge mode (ADR 0028).
    pub fn set_hedged(&mut self, accounts: impl IntoIterator<Item = AccountId>) {
        self.hedged.extend(accounts);
    }

    /// Books `apply` on the legs of a hedged account in a derivative: what
    /// it realised, or `None` for any other position.
    fn on_legs(
        &mut self,
        account: AccountId,
        instrument: InstrumentId,
        apply: impl FnOnce(&mut Legs, &ValidatedSpec) -> Result<(), LedgerError>,
    ) -> Option<i128> {
        if !self.hedged.contains(&account) {
            return None;
        }
        let spec = self
            .specs
            .get(&instrument)
            .filter(|s| s.spec().kind != InstrumentKind::Spot)?;
        let held = self.legs.entry((account, instrument)).or_default();
        let total = |l: &Legs| l.long.realised.saturating_add(l.short.realised);
        let mut next = *held;
        apply(&mut next, spec).ok()?;
        let realised = total(&next).saturating_sub(total(held));
        *held = next;
        Some(realised)
    }

    fn symbol(&self, id: InstrumentId) -> String {
        self.specs
            .get(&id)
            .map(|s| s.spec().symbol.clone())
            .unwrap_or_default()
    }

    /// Input `seq` at `t` produced `outputs`, after the report stores
    /// took them: the input's rows go to the sink.
    pub fn on_committed<'a>(
        &mut self,
        dir: &impl SessionDirectory,
        seq: u64,
        t: SimTime,
        outputs: impl IntoIterator<Item = &'a VenueOutput>,
    ) {
        let mut fills = Vec::new();
        let mut cash = Vec::new();
        for (i, out) in outputs.into_iter().enumerate() {
            let index = u32::try_from(i).unwrap_or(u32::MAX);
            let external = |a: AccountId| dir.store(a).is_some();
            match out {
                VenueOutput::Listed(spec, ..) => {
                    self.specs.insert(spec.spec().id, spec.clone());
                }
                VenueOutput::Core(CoreOutput::Fill(f)) if external(f.account) => {
                    let pos = self.positions.entry((f.account, f.instrument)).or_default();
                    let side = match f.side {
                        Side::Buy => LedgerSide::Buy,
                        Side::Sell => LedgerSide::Sell,
                    };
                    let mut next = *pos;
                    let realised = self.specs.get(&f.instrument).and_then(|spec| {
                        let r = apply_to_position(&mut next, side, f.price, f.qty, spec).ok()?;
                        next.realised = next.realised.checked_add(r)?;
                        Some(r)
                    });
                    if realised.is_some() {
                        *pos = next;
                    } else {
                        // An unknown spec or an overflow the ledger would
                        // have refused: the lots still follow.
                        let lots = i64::try_from(f.qty.0).unwrap_or(i64::MAX);
                        pos.q = match f.side {
                            Side::Buy => pos.q.saturating_add(lots),
                            Side::Sell => pos.q.saturating_sub(lots),
                        };
                    }
                    let of_legs = self.on_legs(f.account, f.instrument, |legs, spec| {
                        legs.apply_fill(f.leg, side, f.price, f.qty, f.fee, spec)
                    });
                    let realised = of_legs.or(realised);
                    fills.push(FillEntry {
                        account: f.account,
                        index,
                        record: None,
                        instrument: f.instrument,
                        symbol: self.symbol(f.instrument),
                        k_cash: self.specs.get(&f.instrument).map(ValidatedSpec::k_cash),
                        adl: false,
                        side: f.side,
                        liquidity: Some(f.liquidity),
                        price: Some(f.price.0),
                        qty: f.qty.0,
                        fee: f.fee,
                        realised: realised.unwrap_or(0),
                    });
                }
                VenueOutput::Core(CoreOutput::AdlClose(a)) if external(a.account) => {
                    let pos = self.positions.entry((a.account, a.instrument)).or_default();
                    // The close goes toward flat: a long sells.
                    let side = if pos.q > 0 { Side::Sell } else { Side::Buy };
                    let net = pos.q;
                    let mut next = *pos;
                    let realised = apply_adl_to_position(&mut next, a.lots.0, a.cash).ok();
                    if realised.is_some() {
                        *pos = next;
                    }
                    pos.q = a.position;
                    let of_legs = self.on_legs(a.account, a.instrument, |legs, _| {
                        legs.apply_adl(net, a.lots.0, a.cash)
                    });
                    let realised = of_legs.or(realised);
                    fills.push(FillEntry {
                        account: a.account,
                        index,
                        record: None,
                        instrument: a.instrument,
                        symbol: self.symbol(a.instrument),
                        k_cash: self.specs.get(&a.instrument).map(ValidatedSpec::k_cash),
                        adl: true,
                        side,
                        liquidity: None,
                        price: None,
                        qty: a.lots.0,
                        fee: 0,
                        realised: realised.unwrap_or(0),
                    });
                }
                VenueOutput::Carried(c) if external(c.account) => {
                    self.positions.insert(
                        (c.account, c.instrument),
                        Position {
                            q: c.q,
                            basis: c.basis,
                            ..Position::default()
                        },
                    );
                }
                VenueOutput::CarriedLegs(c) if external(c.account) => {
                    let leg = |(q, basis)| Position {
                        q,
                        basis,
                        ..Position::default()
                    };
                    self.legs.insert(
                        (c.account, c.instrument),
                        Legs {
                            long: leg(c.long),
                            short: leg(c.short),
                        },
                    );
                }
                VenueOutput::PositionModeChanged(c) => {
                    if c.hedge {
                        self.hedged.insert(c.account);
                    } else {
                        self.hedged.remove(&c.account);
                        self.legs.retain(|(a, _), _| *a != c.account);
                    }
                }
                VenueOutput::Funding(r) => {
                    let LedgerInput::CcpFlows { flows, .. } = &r.input else {
                        continue;
                    };
                    for flow in flows {
                        let Some(instrument) = flow.instrument else {
                            continue;
                        };
                        if !external(flow.account) {
                            continue;
                        }
                        let Some(c_q) =
                            self.specs.get(&instrument).map(ValidatedSpec::cash_quantum)
                        else {
                            continue;
                        };
                        let Ok(amount) = round_flow(&flow.amount, c_q) else {
                            continue;
                        };
                        cash.push(CashEntry {
                            account: flow.account,
                            index,
                            kind: CashKind::Funding,
                            symbol: self.symbol(instrument),
                            leg: None,
                            lots: self
                                .positions
                                .get(&(flow.account, instrument))
                                .map_or(0, |p| p.q),
                            price: None,
                            amount: amount.0,
                        });
                    }
                }
                VenueOutput::Expiry(e) => {
                    for s in &e.settlements {
                        for row in e.closed(s).filter(|r| external(r.account)) {
                            cash.push(CashEntry {
                                account: row.account,
                                index,
                                kind: CashKind::Settlement,
                                symbol: self.symbol(s.instrument),
                                leg: row.leg,
                                lots: row.q,
                                price: Some(s.price),
                                amount: row.amount,
                            });
                        }
                        self.positions.retain(|(_, i), _| *i != s.instrument);
                        self.legs.retain(|(_, i), _| *i != s.instrument);
                    }
                }
                VenueOutput::CarrySettled(c) if external(c.account) => {
                    cash.push(CashEntry {
                        account: c.account,
                        index,
                        kind: CashKind::CarrySettled,
                        symbol: c.symbol.clone(),
                        leg: None,
                        lots: c.q,
                        price: Some(c.price),
                        amount: c.cash,
                    });
                }
                _ => {}
            }
        }
        if fills.is_empty() && cash.is_empty() {
            return;
        }
        self.attach_records(dir, seq, &mut fills);
        self.sink.rows(AccountRows {
            seq,
            t,
            fills,
            cash,
        });
    }

    /// Finds each fill's record in its account's report store: the records
    /// appended since the last read, by `(seq, index)`.
    fn attach_records(&mut self, dir: &impl SessionDirectory, seq: u64, fills: &mut [FillEntry]) {
        let mut accounts: Vec<AccountId> = fills.iter().map(|f| f.account).collect();
        accounts.sort_unstable();
        accounts.dedup();
        for account in accounts {
            let Some(store) = dir.store(account) else {
                continue;
            };
            let from = self.read.get(&account).map_or(1, |r| r.saturating_add(1));
            let page = store.select(from, usize::MAX, |r| {
                r.seq == seq
                    && matches!(
                        r.output,
                        VenueOutput::Core(CoreOutput::Fill(_) | CoreOutput::AdlClose(_))
                    )
            });
            self.read.insert(account, page.through);
            let by_index: BTreeMap<u32, Arc<Record>> =
                page.records.into_iter().map(|r| (r.index, r)).collect();
            for f in fills.iter_mut().filter(|f| f.account == account) {
                f.record = by_index.get(&f.index).cloned();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug, Default, Clone)]
    struct Collect(Arc<Mutex<Vec<AccountRows>>>);

    impl AccountSink for Collect {
        fn rows(&mut self, rows: AccountRows) {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(rows);
        }
    }

    /// One external account, with no session.
    struct One(AccountId, Arc<crate::reports::AccountStore>);

    impl SessionDirectory for One {
        fn account_of(&self, _: xynthex_types::SessionId) -> Option<AccountId> {
            None
        }
        fn live(
            &self,
            _: AccountId,
        ) -> Vec<(
            xynthex_types::SessionId,
            crate::outbound::Outbound<Arc<Record>>,
        )> {
            Vec::new()
        }
        fn store(&self, account: AccountId) -> Option<Arc<crate::reports::AccountStore>> {
            (account == self.0).then(|| Arc::clone(&self.1))
        }
        fn take_request(&self, _: u64) -> Option<crate::reports::Request> {
            None
        }
    }

    /// ADR 0028: a long of 2 from 100 and a short of 1 from 110 that expire
    /// at 120 earned 30: the net position booked 10 at the crossing, which no
    /// fill shows, and 20 at the expiry. The history has a row per leg, 40
    /// and -10, so it adds up; a matched pair, which has no net row, too.
    #[test]
    fn the_history_of_a_hedged_expiry_adds_up_to_what_it_earned() {
        use xynthex_core::ledger::{LegSettlement, SettlementRecord, SettlementRow};
        use xynthex_core::lifecycle::ExpiryRecord;
        use xynthex_core::outputs::Fill;
        use xynthex_types::{
            AssetCode, CashQuantum, DatedTerms, ExecId, FeeScheduleId, InstrumentSpec, Lots,
            OrderId, Seq, SimDuration, Ticks, TradeId,
        };
        const USDC: i128 = 1_000_000;
        let (account, future) = (AccountId(1), InstrumentId(7));
        let expiry = SimTime(1_806_048_000_000_000_000);
        let mut spec = InstrumentSpec {
            id: future,
            symbol: String::new(),
            kind: InstrumentKind::Future,
            underlying: AssetCode::new("XYZ").unwrap(),
            quote: AssetCode::new("USDC").unwrap(),
            settlement: AssetCode::new("USDC").unwrap(),
            contract_size: Decimal::ONE,
            tick: Decimal::new(1, 2),
            lot: Decimal::ONE,
            min_qty: Lots(1),
            max_qty: Lots(1_000),
            fee_schedule: FeeScheduleId(0),
            dated: Some(DatedTerms {
                expiry,
                listing_time: SimTime(0),
                settlement_window: SimDuration::from_millis(1_800_000).unwrap(),
                date_key: None,
            }),
        };
        spec.symbol = spec.canonical_symbol().unwrap();
        let spec = spec.validate(CashQuantum::MICRO).unwrap();
        let fill = |seq: u64, side: Side, price: u128, qty: u64, leg: PositionSide| {
            VenueOutput::Core(CoreOutput::Fill(Fill {
                exec: ExecId {
                    seq: Seq(seq),
                    index: 0,
                },
                trade: TradeId(seq),
                order: OrderId(seq),
                account,
                instrument: future,
                side,
                liquidity: Liquidity::Taker,
                price: Ticks(price),
                qty: Lots(qty),
                leaves: Lots(0),
                fee: 0,
                leg: Some(leg),
            }))
        };
        // The long's lots, the net row and the two legs' amounts.
        for (long, net, amounts) in [
            (2_i64, Some(20 * USDC), [40 * USDC, -10 * USDC]),
            (1, None, [20 * USDC, -10 * USDC]),
        ] {
            let sink = Collect::default();
            let mut log = AccountLog::new(Box::new(sink.clone()));
            log.define(spec.clone());
            log.set_hedged([account]);
            let dir = One(account, Arc::new(crate::reports::AccountStore::new(16)));
            let qty = long.unsigned_abs();
            let opened = [
                fill(1, Side::Buy, 10_000, qty, PositionSide::Long),
                fill(2, Side::Sell, 11_000, 1, PositionSide::Short),
            ];
            for (seq, out) in (1..).zip(&opened) {
                log.on_committed(&dir, seq, SimTime(seq), [out]);
            }
            let price = Decimal::from(120);
            let leg = |leg, q: i64, basis: i128, amount| LegSettlement {
                account,
                instrument: future,
                leg,
                q,
                basis,
                transfer: amount,
                realised: amount,
            };
            let out = VenueOutput::Expiry(ExpiryRecord {
                expiry,
                price,
                samples: 1,
                fixings: Vec::new(),
                carried: None,
                stale_count: 0,
                settlements: vec![SettlementRecord {
                    seq: Seq(3),
                    t: expiry,
                    instrument: future,
                    expiry,
                    price,
                    rows: net
                        .map(|transfer| SettlementRow {
                            account,
                            q: long - 1,
                            basis: 100 * USDC,
                            transfer,
                            realised: transfer,
                        })
                        .into_iter()
                        .collect(),
                }],
                legs: vec![
                    leg(
                        PositionSide::Long,
                        long,
                        i128::from(long) * 100 * USDC,
                        amounts[0],
                    ),
                    leg(PositionSide::Short, -1, -110 * USDC, amounts[1]),
                ],
            });
            log.on_committed(&dir, 3, expiry, [&out]);
            let rows = sink.0.lock().unwrap();
            let fills: i128 = rows
                .iter()
                .flat_map(|r| r.fills.iter().map(|f| f.realised))
                .sum();
            assert_eq!(fills, 0, "both fills open a leg");
            let told: Vec<_> = rows[2]
                .cash
                .iter()
                .map(|c| (c.kind, c.leg, c.lots, c.amount))
                .collect();
            assert_eq!(
                told,
                [
                    (
                        CashKind::Settlement,
                        Some(PositionSide::Long),
                        long,
                        amounts[0]
                    ),
                    (
                        CashKind::Settlement,
                        Some(PositionSide::Short),
                        -1,
                        amounts[1]
                    ),
                ]
            );
        }
    }

    #[test]
    fn cash_kinds_are_named_as_the_store_keeps_them() {
        assert_eq!(CashKind::Funding.name(), "funding");
        assert_eq!(CashKind::Settlement.name(), "settlement");
        assert_eq!(CashKind::CarrySettled.name(), "carrySettled");
        let log = AccountLog::new(Box::new(Collect::default()));
        assert!(log.symbol(InstrumentId(9)).is_empty());
    }
}
