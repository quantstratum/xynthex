//! Admission (XM2-11, CORE 8.3, ECON 11.2): per-agent rate limits in
//! simulated time and the pre-trade check of the M2 collateral contract.
//!
//! [`Gate`] is the exchange's [`Admission`] hook, so it runs inside the
//! order flow: after the `ClOrdId` is consumed and the status, quantity and
//! collar are checked, and, for a replace, after the owner check. Before each
//! input, [`LedgeredExchange::apply_admitted`] computes the pre-trade verdict
//! from the ledger and hands it to the gate; the hook applies the rate limit
//! first and the verdict second. A refusal is a `Rejected` (or
//! `ReplaceRejected`) output with an [`AdmissionReject`], recorded in the
//! tape; agents' own pre-checks never replace it (ADR 0008).
//!
//! The pre-trade check:
//!
//! - **Cash-funded buys** (spot, and option purchases with no short to buy
//!   back): the account must be `Healthy`, and its USDC must cover the cash
//!   and maximum fee, less what its resting cash-funded buys of any kind
//!   reserve.
//! - **Spot sells:** the XYZ must cover the order and the resting spot sells.
//! - **The rest** (futures, perps, option sales and buy-backs):
//!   [`Ledger::pre_trade`]: a risk-reducing order passes in every state
//!   (under `xynthex-m2/4` and the scenario rule only if the account can
//!   also pay its loss against the mark, QA N32: `Gate::check_loss`);
//!   otherwise the account must be `Healthy` and keep `collateral >= im`
//!   with all its resting margined orders filled (the reducing ones too,
//!   since the orders after them build on the position they leave).
//!
//! A replace is checked as the order it becomes, without its old shape.

use crate::exchange::{Admission, CoreInput, PriceBand};
use crate::ledger::collateral::{AccountState, MarginParams, OrderRisk, PreTrade, Prices, Resting};
use crate::ledger::{Asset, Ledger, LedgerAccount, Side as LedgerSide};
use crate::orders::{NewOrder, OrderCommand, OrderEntry, OrderKind, Owner, Side, Tif};
use crate::outputs::{AdmissionReject, CoreOutput};
use crate::posting::{FillPrices, LedgeredExchange};
use crate::router::{Book, InstrumentStatus};
use crate::scenario_exact::DenseScenarios;
use crate::scenario_margin::{self, MarginRule, OptionScenarios, ScenarioMarks};
use std::collections::{BTreeMap, VecDeque};
use xynthex_types::{
    AccountId, Decimal, InstrumentId, InstrumentKind, Lots, Seq, SimDuration, SimTime, Ticks,
};

/// A per-agent rate limit: at most `max_orders` order commands in any
/// window of `window` simulated time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimit {
    /// The window.
    pub window: SimDuration,
    /// Commands allowed per window.
    pub max_orders: u32,
}

/// The two figures an admission compares, in quanta (XM8-14): what the
/// order requires and what the account has for it. Under M2 the initial
/// margin after the order and the collateral after it, less its largest
/// fee and the cash reserved; under the scenario rule the admission figure
/// and the collateral less the cash reserved; for a cash-funded buy that
/// its cash refuses, the cash it spends with the resting ones and the
/// account's cash (an admitted one goes on to the margin check, whose
/// figures replace them); for a spot sale the XYZ lots it sells with the
/// resting ones and the XYZ held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionFigures {
    /// What the order requires.
    pub required: i128,
    /// What the account has for it.
    pub available: i128,
}

/// The admission state of a run, and the exchange's admission hook.
#[derive(Debug, Clone)]
pub struct Gate {
    margin: MarginParams,
    /// `margin.rule` (ADR 0014 section 6).
    rule: MarginRule,
    /// The scenario values of the marked options, under the scenario rule.
    scenarios: ScenarioMarks,
    /// `scenarios` in the dense form of the fast exact path (XM4-00).
    dense: DenseScenarios,
    /// Whether admission and views take the fast exact figures (XM4-00);
    /// a host option, never recorded: off, every figure comes from
    /// margin-rs, for the release comparison of `docs/ci.md`.
    fast: bool,
    rate: Option<RateLimit>,
    /// The pre-trade verdict of the input being applied.
    pending: Option<Result<(), AdmissionReject>>,
    /// Whether the new order being applied closes its account's whole
    /// position ([`Admission::closes_position`]).
    closing: bool,
    /// The account's position on the instrument of the reduce-only order
    /// being applied ([`Admission::reduce_only_position`], issue #21).
    reduce_only_position: Option<i64>,
    /// Whether the new order being applied names a leg it may not, or none
    /// where it must ([`Admission::wrong_leg`], ADR 0028).
    wrong_leg: bool,
    /// The price band of the instrument of the order or replace being
    /// applied ([`Admission::price_band`], ADR 0027).
    price_band: Option<PriceBand>,
    /// The worst price the account can pay for the immediate risk-reducing
    /// order being applied ([`Admission::loss_limit`], QA N32).
    loss_limit: Option<Ticks>,
    /// Whether orders are banded around the mark (ADR 0027): always, but
    /// in tests of the admission rule beyond the band.
    banded: bool,
    /// Set by [`LedgeredExchange::admission_figures`] only: the figures of the verdict
    /// being computed. Never recorded, never read by the run.
    figures: Option<Option<AdmissionFigures>>,
    /// The instants of each owner's recent commands (checkpointed class A state).
    recent: BTreeMap<Owner, VecDeque<SimTime>>,
    /// Per-owner sliding-window rate limiters from `risk-rs` (cache mirrored
    /// from `recent`, never recorded directly).
    rate_windows: BTreeMap<Owner, risk_rs::RingSlidingWindow>,
    /// Each account's state at its last view, for the `Default` exit rule.
    states: BTreeMap<AccountId, AccountState>,
    /// The incremental scenario records (`docs/design/margin-incremental.md`),
    /// synced at every evaluation site; a cache of the committed state, never
    /// recorded. In a `RefCell` so a read-only site can sync it.
    pm: std::cell::RefCell<crate::scenario_incremental::PmRecords>,
    /// The admission aggregates under M2 (ADR 0018), synced at every
    /// evaluation site like `pm`; a cache, never recorded.
    m2: std::cell::RefCell<crate::m2_aggregates::M2Records>,
    /// Each account's position terms of its collateral view under M2
    /// (XM8-22), synced like `m2`; a cache, never recorded.
    valuation: std::cell::RefCell<crate::valuation::ValuationRecords>,
}

struct Published<F>(F);

impl<F: Fn(InstrumentId) -> FillPrices> Prices for Published<F> {
    fn index(&self) -> Decimal {
        (self.0)(InstrumentId(0)).index
    }
    fn mark(&self, instrument: InstrumentId) -> Option<Decimal> {
        (self.0)(instrument).mark
    }
}

const fn ledger_side(side: Side) -> LedgerSide {
    match side {
        Side::Buy => LedgerSide::Buy,
        Side::Sell => LedgerSide::Sell,
    }
}

fn limit_of(order: &NewOrder, book: &Book, collar: Ticks) -> Option<Ticks> {
    match order.kind {
        OrderKind::Limit { price, .. } => Some(price),
        OrderKind::Market => match order.side {
            Side::Buy => book
                .best_ask()
                .and_then(|a| a.0.checked_add(collar.0))
                .map(Ticks),
            Side::Sell => book
                .best_bid()
                .map(|b| Ticks(b.0.saturating_sub(collar.0).max(1))),
        },
    }
}

/// Whether `order` never rests: market, IOC or FOK.
const fn immediate(order: &NewOrder) -> bool {
    match order.kind {
        OrderKind::Market => true,
        OrderKind::Limit { tif, .. } => matches!(tif, Tif::Ioc | Tif::Fok),
    }
}

/// A resting order on the rule's terms.
pub(crate) const fn risk_of(e: &OrderEntry) -> OrderRisk {
    OrderRisk {
        instrument: e.instrument,
        side: ledger_side(e.side),
        qty: e.leaves.0,
        price: e.limit,
    }
}

/// The last tick at which a `side` order loses nothing against `mark`: the
/// mark rounded down for a buy, up for a sell. `None` if it does not fit.
pub(crate) fn mark_tick(mark: Decimal, tick: Decimal, side: Side) -> Option<u128> {
    let ticks = mark.checked_div(tick)?;
    u128::try_from(match side {
        Side::Buy => ticks.floor(),
        Side::Sell => ticks.ceil(),
    })
    .ok()
}

fn other(reason: &'static str) -> AdmissionReject {
    AdmissionReject::Other(reason)
}

impl Gate {
    /// A gate.
    #[must_use]
    pub const fn new(margin: MarginParams, rate: Option<RateLimit>) -> Self {
        Self {
            margin,
            rule: MarginRule::M2,
            scenarios: ScenarioMarks::new(),
            dense: DenseScenarios::new_empty(),
            fast: true,
            rate,
            pending: None,
            closing: false,
            reduce_only_position: None,
            wrong_leg: false,
            price_band: None,
            loss_limit: None,
            banded: true,
            figures: None,
            recent: BTreeMap::new(),
            rate_windows: BTreeMap::new(),
            states: BTreeMap::new(),
            pm: std::cell::RefCell::new(crate::scenario_incremental::PmRecords::new()),
            m2: std::cell::RefCell::new(crate::m2_aggregates::M2Records::new()),
            valuation: std::cell::RefCell::new(crate::valuation::ValuationRecords::new()),
        }
    }

    /// The gate with no price band (ADR 0027), for tests of the admission
    /// rule at prices beyond it: the scenario ranges reach 10 % from the
    /// mark, the band 5 %. No run builds it.
    #[doc(hidden)]
    #[must_use]
    pub const fn without_price_band(mut self) -> Self {
        self.banded = false;
        self
    }

    /// The gate under `rule` (`margin.rule`; [`MarginRule::M2`] by default).
    #[must_use]
    pub fn with_rule(mut self, rule: MarginRule) -> Self {
        self.rule = rule;
        self.rebuild_dense();
        self
    }

    fn rebuild_dense(&mut self) {
        self.pm.get_mut().clear();
        let m2 = self.m2.get_mut();
        let on = m2.is_on();
        m2.set_v2(self.rule.is_m2_v2());
        m2.set_on(on);
        self.dense = match &self.rule {
            MarginRule::ScenarioPm(pm) => DenseScenarios::new(pm, &self.scenarios),
            MarginRule::M2 | MarginRule::M2V2 | MarginRule::M2V3 | MarginRule::M2V4 => {
                DenseScenarios::new_empty()
            }
        };
    }

    /// Whether an admission is in flight: a verdict, a close or figures
    /// not yet taken. A checkpoint is refused then.
    #[must_use]
    pub(crate) const fn in_flight(&self) -> bool {
        self.pending.is_some()
            || self.closing
            || self.reduce_only_position.is_some()
            || self.wrong_leg
            || self.price_band.is_some()
            || self.loss_limit.is_some()
            || self.figures.is_some()
    }

    /// Drops an owner's rate limit window: for a closed session, which
    /// can send nothing again.
    pub(crate) fn forget_owner(&mut self, owner: Owner) {
        self.recent.remove(&owner);
        self.rate_windows.remove(&owner);
    }

    /// Appends the class A state (`docs/design/checkpoint.md` 1): the
    /// scenario values, the rate limit windows and the account states.
    /// The dense scenarios and the incremental records are caches; the
    /// verdict of an input in flight must be empty at a boundary (the
    /// venue checks [`Self::in_flight`] first).
    pub(crate) fn put_state(&self, out: &mut Vec<u8>) -> crate::checkpoint::codec::R<()> {
        use crate::checkpoint::codec::{Ck, invalid};
        // Every field, named: a new one breaks the build here until it
        // is classed (`docs/design/checkpoint.md` 1).
        let Self {
            margin: _,
            rule: _,
            scenarios,
            dense: _,
            fast: _,
            rate: _,
            pending: _,
            closing: _,
            reduce_only_position: _,
            wrong_leg: _,
            price_band: _,
            loss_limit: _,
            banded: _,
            figures: _,
            recent,
            rate_windows: _,
            states,
            pm: _,
            m2: _,
            valuation: _,
        } = self;
        if self.in_flight() {
            return Err(invalid("an admission in flight"));
        }
        scenarios.put(out)?;
        recent.put(out)?;
        states.put(out)
    }

    /// Restores [`Self::put_state`] over a gate built from the same
    /// configuration, then rebuilds its caches from the restored values.
    pub(crate) fn get_state(
        &mut self,
        d: &mut xynthex_types::xenc::Decoder<'_>,
    ) -> crate::checkpoint::codec::R<()> {
        use crate::checkpoint::codec::Ck;
        self.scenarios = Ck::get(d)?;
        self.recent = Ck::get(d)?;
        self.rate_windows.clear();
        if let Some(limit) = self.rate
            && let Ok(cap) = usize::try_from(limit.max_orders)
            && cap > 0
            && limit.window.0 > 0
        {
            for (&owner, times) in &self.recent {
                if let Ok(mut win) = risk_rs::RingSlidingWindow::new(cap, limit.window.0, false) {
                    for &ts in times {
                        let _ = win.check_and_record(risk_rs::TimestampNs(ts.0), false);
                    }
                    self.rate_windows.insert(owner, win);
                }
            }
        }
        self.states = Ck::get(d)?;
        self.rebuild_dense();
        self.valuation.get_mut().clear();
        Ok(())
    }

    /// `margin.rule`.
    #[must_use]
    pub const fn rule(&self) -> &MarginRule {
        &self.rule
    }

    /// The scenario values of the marked options (empty under M2).
    #[must_use]
    pub const fn scenarios(&self) -> &ScenarioMarks {
        &self.scenarios
    }

    /// The gate with the scenario values `scenarios`, for a gate used
    /// without a venue (the venue sets an option's values at each of its
    /// marks).
    #[must_use]
    pub fn with_scenarios(mut self, scenarios: ScenarioMarks) -> Self {
        self.scenarios = scenarios;
        self.rebuild_dense();
        self
    }

    /// Sets option `id`'s scenario values, which the venue computes at each
    /// of its marks.
    pub fn set_scenarios(&mut self, id: InstrumentId, values: OptionScenarios) {
        self.pm.get_mut().mark_changed(id);
        self.m2.get_mut().mark_written();
        self.valuation.get_mut().mark_written();
        if let MarginRule::ScenarioPm(pm) = &self.rule {
            self.dense.set(pm, id, &values);
        }
        self.scenarios.insert(id, values);
    }

    /// Forgets option `id`'s scenario values (it expired).
    pub fn remove_scenarios(&mut self, id: InstrumentId) {
        self.pm.get_mut().mark_changed(id);
        self.m2.get_mut().mark_written();
        self.valuation.get_mut().mark_written();
        self.dense.remove(id);
        self.scenarios.remove(&id);
    }

    /// The valuation records' counters (tests, XM8-22).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn valuation_stats(&self) -> crate::valuation::ValuationStats {
        self.valuation.borrow().stats
    }

    /// The incremental scenario records' counters (tests).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn pm_stats(&self) -> crate::scenario_incremental::PmStats {
        self.pm.borrow().stats
    }

    /// Notes that the venue wrote instrument `id`'s published mark (a hook
    /// of the incremental scenario records).
    pub fn mark_changed(&mut self, id: InstrumentId) {
        self.pm.get_mut().mark_changed(id);
        self.m2.get_mut().mark_written();
        self.valuation.get_mut().mark_written();
    }

    /// Turns the M2 admission aggregates (ADR 0018) on or off. The caller
    /// must report every write of a published mark ([`Gate::mark_changed`]),
    /// as the venue does; no output depends on it.
    pub fn set_admission_aggregates(&mut self, on: bool) {
        // Off, the host owes no mark writes: records kept from before
        // could be stale when the aggregates come back on (XM8-22).
        if on && !self.m2.get_mut().is_on() {
            self.valuation.get_mut().clear();
        }
        self.m2.get_mut().set_on(on);
    }

    /// The counters of the M2 admission aggregates: checks answered from
    /// them and checks that took the full path (diagnostic only).
    #[must_use]
    pub fn admission_stats(&self) -> crate::m2_aggregates::M2Stats {
        self.m2.borrow().stats
    }

    /// The dense form of [`Gate::scenarios`] (XM4-00).
    #[must_use]
    pub const fn dense(&self) -> &DenseScenarios {
        &self.dense
    }

    /// The dense table when the fast figures are on.
    #[must_use]
    pub const fn fast_table(&self) -> Option<&DenseScenarios> {
        if self.fast { Some(&self.dense) } else { None }
    }

    /// Turns the fast exact figures on (the default) or off: off, every
    /// scenario figure comes from margin-rs. No output depends on it.
    pub const fn set_fast_figures(&mut self, on: bool) {
        self.fast = on;
    }

    /// The account's state at its last view, if any.
    #[must_use]
    pub fn state(&self, account: AccountId) -> Option<AccountState> {
        self.states.get(&account).copied()
    }

    /// Records the state of a published collateral view (sub-step 2.8), so
    /// admission and the next view see it.
    pub(crate) fn set_state(&mut self, account: AccountId, state: AccountState) {
        self.states.insert(account, state);
    }

    /// Records a command of `owner` at `t`; false if it exceeds the limit.
    fn admit_rate(&mut self, owner: Owner, t: SimTime) -> bool {
        let Some(limit) = self.rate else {
            return true;
        };
        let cap = usize::try_from(limit.max_orders).unwrap_or(usize::MAX);
        if cap == 0 {
            return false;
        }
        if limit.window.0 == 0 {
            return true;
        }
        let win = match self.rate_windows.entry(owner) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                let Ok(mut created) = risk_rs::RingSlidingWindow::new(cap, limit.window.0, false)
                else {
                    return false;
                };
                if let Some(existing) = self.recent.get(&owner) {
                    for &ts in existing {
                        let _ = created.check_and_record(risk_rs::TimestampNs(ts.0), false);
                    }
                }
                e.insert(created)
            }
        };
        if !win.check_and_record(risk_rs::TimestampNs(t.0), false) {
            return false;
        }
        let recent = self.recent.entry(owner).or_default();
        while recent
            .front()
            .is_some_and(|first| t.since(*first).is_some_and(|d| d >= limit.window))
        {
            recent.pop_front();
        }
        recent.push_back(t);
        true
    }

    /// True if a buy of `e` is funded in cash: spot, or an option with no
    /// short position to buy back.
    fn cash_funded(
        ledger: &Ledger,
        account: AccountId,
        instrument: InstrumentId,
        side: Side,
    ) -> bool {
        side == Side::Buy
            && match ledger.instrument_spec(instrument).map(|s| s.spec().kind) {
                Some(InstrumentKind::Spot) => true,
                Some(InstrumentKind::Option { .. }) => ledger.position(account, instrument).q >= 0,
                _ => false,
            }
    }

    /// Keeps the figures a verdict compared, when `admission_figures` asks.
    fn note(&mut self, required: i128, available: i128) {
        if let Some(slot) = self.figures.as_mut() {
            *slot = Some(AdmissionFigures {
                required,
                available,
            });
        }
    }

    /// The loss test of a risk-reducing `order` (QA N32), under the rules
    /// that make it ([`MarginRule::tests_reducing_loss`]). With no margin
    /// test an account could buy back a worthless short at any price from
    /// another account of the same user, and the insurance fund would pay
    /// what it did not have. `bounded` is the order's limit, inside the price
    /// band if it is immediate.
    ///
    /// - An order at the mark or better passes in every state (ECON 11.2).
    /// - Otherwise [`Ledger::loss_budget`], less the loss of every resting
    ///   order of the account (they may all fill, reducing or not, so the
    ///   same collateral is never spent twice; a resting cash-funded buy
    ///   counts what it pays over the mark, since the rest stays the
    ///   account's in XYZ or options), must cover its loss and largest fee.
    /// - An immediate order that does not fit is clipped to the worst price
    ///   that does ([`Admission::loss_limit`]): a market order's collar limit
    ///   is far beyond what it pays, and must not refuse an ordinary close.
    #[expect(clippy::too_many_arguments, reason = "the check's inputs")]
    fn check_loss(
        &mut self,
        ledger: &Ledger,
        own: &[&OrderEntry],
        order: &NewOrder,
        risk: &OrderRisk,
        bounded: Ticks,
        view: &crate::ledger::collateral::CollateralView,
        prices: &impl Prices,
    ) -> Result<(), AdmissionReject> {
        let loss_at = |price: Ticks| {
            ledger
                .order_loss(&OrderRisk { price, ..*risk }, prices)
                .map_err(|_| other("order loss"))
        };
        let index = prices.index();
        let cost_at = |price: Ticks, loss: i128| {
            ledger
                .max_fee(order.instrument, price, order.qty, index)
                .map_err(|_| other("fee"))?
                .get()
                .checked_add(loss)
                .ok_or(other("order loss overflow"))
        };
        let loss = loss_at(bounded)?;
        if loss == 0 {
            return Ok(());
        }
        let mut room = ledger
            .loss_budget(view, risk)
            .map_err(|_| other("loss budget"))?;
        for e in own {
            let resting = ledger
                .order_loss(&risk_of(e), prices)
                .map_err(|_| other("order loss"))?;
            room = room
                .checked_sub(resting)
                .ok_or(other("order loss overflow"))?;
        }
        let cost = cost_at(bounded, loss)?;
        if room >= cost {
            return Ok(());
        }
        self.note(cost, room);
        // A liquidation order is privileged: nothing clips it.
        if !immediate(order) || order.owner == Owner::Liquidation {
            return Err(AdmissionReject::InsufficientCollateral);
        }
        // Bisect between the mark, where the loss is 0, and `bounded`: loss
        // and fee together never fall as the price worsens.
        let (Some(mark), Some(spec)) = (
            prices.mark(order.instrument),
            ledger.instrument_spec(order.instrument),
        ) else {
            return Err(AdmissionReject::InsufficientCollateral);
        };
        let (mut fits, mut beyond) = (
            mark_tick(mark, spec.spec().tick, order.side).ok_or(other("mark in ticks"))?,
            bounded.0,
        );
        while fits.abs_diff(beyond) > 1 {
            let mid = fits.min(beyond) + fits.abs_diff(beyond) / 2;
            let loss = loss_at(Ticks(mid))?;
            if loss == 0 || room >= cost_at(Ticks(mid), loss)? {
                fits = mid;
            } else {
                beyond = mid;
            }
        }
        if fits == 0 {
            return Err(AdmissionReject::InsufficientCollateral);
        }
        self.loss_limit = Some(Ticks(fits));
        Ok(())
    }

    /// The pre-trade verdict on `order` at `limit`; `replacing` is excluded
    /// from the resting orders. `bounded` is `limit` as
    /// [`Gate::check_loss`] reads it.
    #[expect(clippy::too_many_arguments, reason = "the check's inputs")]
    fn check(
        &mut self,
        ledger: &Ledger,
        resting: &[OrderEntry],
        order: &NewOrder,
        limit: Ticks,
        bounded: Ticks,
        replacing: Option<OrderEntry>,
        prices: &impl Prices,
        view: Result<crate::ledger::collateral::CollateralView, scenario_margin::PmError>,
    ) -> Result<(), AdmissionReject> {
        let own: Vec<&OrderEntry> = resting
            .iter()
            .filter(|e| e.account == order.account && replacing.is_none_or(|r| r.id != e.id))
            .collect();
        let kind = ledger
            .instrument_spec(order.instrument)
            .ok_or(other("instrument not in the ledger"))?
            .spec()
            .kind;
        let index = prices.index();
        // E1, read through the incremental record by the caller
        // (`LedgeredExchange::pm_view`).
        let view = view.map_err(|_| other("collateral view"))?;
        self.states.insert(order.account, view.state);
        // Cash spent by resting cash-funded buys, and by this order if it is
        // one, buys no collateral (XYZ and long options count zero), so it
        // comes out of the one budget that also carries the margin.
        let cost =
            |instrument: InstrumentId, price: Ticks, qty: Lots| -> Result<i128, AdmissionReject> {
                let cash = ledger
                    .order_cash(instrument, price, qty)
                    .map_err(|_| other("cash"))?;
                let fee = ledger
                    .max_fee(instrument, price, qty, index)
                    .map_err(|_| other("fee"))?
                    .get();
                cash.checked_add(fee).ok_or(other("reservation overflow"))
            };
        let mut reserved = 0_i128;
        for e in own
            .iter()
            .filter(|e| Self::cash_funded(ledger, e.account, e.instrument, e.side))
        {
            reserved = reserved
                .checked_add(cost(e.instrument, e.limit, e.leaves)?)
                .ok_or(other("reservation overflow"))?;
        }
        let funded = Self::cash_funded(ledger, order.account, order.instrument, order.side);
        if funded {
            if view.state != AccountState::Healthy {
                return Err(AdmissionReject::ReduceOnly);
            }
            let spend = reserved
                .checked_add(cost(order.instrument, limit, order.qty)?)
                .ok_or(other("reservation overflow"))?;
            self.note(spend, view.cash_usdc);
            if view.cash_usdc < spend {
                return Err(AdmissionReject::InsufficientCollateral);
            }
            reserved = spend;
        }
        if kind == InstrumentKind::Spot && !funded {
            let xyz = ledger
                .balance(LedgerAccount::Participant(order.account), Asset::Base)
                .map_err(|_| other("unknown account"))?;
            let selling: u64 = own
                .iter()
                .filter(|e| e.instrument == order.instrument && e.side == Side::Sell)
                .map(|e| e.leaves.0)
                .sum();
            let total = i128::from(selling) + i128::from(order.qty.0);
            self.note(total, xyz);
            return if xyz >= total {
                Ok(())
            } else {
                Err(AdmissionReject::InsufficientCollateral)
            };
        }
        if let MarginRule::ScenarioPm(pm) = &self.rule {
            // The account's record, synced at this verdict: an evaluation's
            // exact figure from it, `None` where it does not answer or the
            // fast figures are off (`docs/design/margin-incremental.md`).
            let replacing = replacing.map(|e| e.id);
            let records = &self.pm;
            let dense = &self.dense;
            let fast = self.fast;
            let exact = |change: crate::scenario_terms::Change| -> Option<Decimal> {
                if !fast {
                    return None;
                }
                let env = crate::scenario_terms::Env {
                    ledger,
                    prices,
                    pm,
                    dense,
                };
                records.borrow_mut().exact(&env, order.account, change)
            };
            let mut figures = self.figures.take();
            let verdict = Self::check_pm(
                &mut figures,
                ledger,
                &own,
                order,
                limit,
                kind,
                view,
                prices,
                pm,
                &self.scenarios,
                self.fast_table(),
                Records {
                    exact: &exact,
                    replacing,
                },
            );
            self.figures = figures;
            if verdict? == Pass::Reducing {
                let risk = OrderRisk {
                    instrument: order.instrument,
                    side: ledger_side(order.side),
                    qty: order.qty.0,
                    price: limit,
                };
                return self.check_loss(ledger, &own, order, &risk, bounded, &view, prices);
            }
            return Ok(());
        }
        let position = ledger.position(order.account, order.instrument).q;
        let mut room = position.unsigned_abs();
        let mut reducing = 0_u64;
        let mut filled = Vec::new();
        for e in &own {
            let margined = !matches!(
                ledger.instrument_spec(e.instrument).map(|s| s.spec().kind),
                Some(InstrumentKind::Spot) | None
            );
            if !margined || Self::cash_funded(ledger, e.account, e.instrument, e.side) {
                continue;
            }
            let opposite = e.instrument == order.instrument
                && match e.side {
                    Side::Buy => position < 0,
                    Side::Sell => position > 0,
                };
            if opposite && e.leaves.0 <= room {
                room -= e.leaves.0;
                reducing += e.leaves.0;
            }
            filled.push(OrderRisk {
                instrument: e.instrument,
                side: ledger_side(e.side),
                qty: e.leaves.0,
                price: e.limit,
            });
        }
        // A cash-funded order is already paid for above: the margin test
        // then runs on a zero-size probe, with its cost in `reserved`.
        let risk = OrderRisk {
            instrument: order.instrument,
            side: ledger_side(order.side),
            qty: if funded { 0 } else { order.qty.0 },
            price: limit,
        };
        if self.rule.tests_reducing_loss()
            && !funded
            && ledger
                .is_risk_reducing(order.account, &risk, reducing)
                .map_err(|_| other("risk reducing"))?
        {
            return self.check_loss(ledger, &own, order, &risk, bounded, &view, prices);
        }
        let fee = if funded {
            xynthex_types::CashQ(0)
        } else {
            ledger
                .max_fee(order.instrument, limit, order.qty, index)
                .map_err(|_| other("fee"))?
        };
        let mut budget = view;
        budget.collateral = view
            .collateral
            .checked_sub(reserved)
            .ok_or(other("collateral overflow"))?;
        let v2 = self.rule.is_m2_v2();
        let resting_view = Resting {
            reducing,
            increasing: &filled,
        };
        let verdict = if v2 {
            ledger.pre_trade_v2(&budget, &risk, &resting_view, fee, prices, &self.margin)
        } else {
            ledger.pre_trade(&budget, &risk, &resting_view, fee, prices, &self.margin)
        }
        .map_err(|_| other("pre-trade check"))?;
        if self.figures.is_some()
            && matches!(
                verdict,
                PreTrade::Covered | PreTrade::InsufficientCollateral
            )
        {
            let (available, im) = if v2 {
                ledger.pre_trade_figures_v2(
                    &budget,
                    &risk,
                    &resting_view,
                    fee,
                    prices,
                    &self.margin,
                )
            } else {
                ledger.pre_trade_figures(&budget, &risk, &resting_view, fee, prices, &self.margin)
            }
            .map_err(|_| other("pre-trade check"))?;
            self.note(im, available);
        }
        match verdict {
            PreTrade::RiskReducing | PreTrade::Covered => Ok(()),
            PreTrade::InsufficientCollateral => Err(AdmissionReject::InsufficientCollateral),
            PreTrade::ReduceOnly => Err(AdmissionReject::ReduceOnly),
        }
    }

    /// The margin test under `xynthex-scenario-pm/1` (ADR 0014 section 6,
    /// "Resting orders"), after the cash and spot checks of [`Gate::check`],
    /// which are the same under both rules:
    ///
    /// - a risk-reducing order passes in every state (ECON 11.2) when it
    ///   also passes [`scenario_margin::reduces_risk`] (XM3-13b) and then
    ///   [`Gate::check_loss`], which the caller runs on [`Pass::Reducing`]:
    ///   the netted test bounds the loss by the requirement the order
    ///   releases, not by what the account has (QA N32);
    /// - otherwise the account must be `Healthy`, and
    ///   `collateral - reserved - max_fee >= admission figure`
    ///   ([`scenario_margin::admission_figure`]): over the positions and
    ///   every resting futures, perp and option order of the account and
    ///   the new one, `max(D_adm, S) + F_adm + G_adm`. `reserved` is the cash and maximum fee of the resting and
    ///   new spot buys (XYZ is zero collateral, D6, so that cash buys no
    ///   collateral) and the maximum fee of the resting option buys; an
    ///   option buy's premium is in its loss `l_os = Qc * M * (p - m_s)`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the check's inputs, split out of `check`"
    )]
    fn check_pm(
        figures: &mut Option<Option<AdmissionFigures>>,
        ledger: &Ledger,
        own: &[&OrderEntry],
        order: &NewOrder,
        limit: Ticks,
        kind: InstrumentKind,
        view: crate::ledger::collateral::CollateralView,
        prices: &impl Prices,
        pm: &scenario_margin::PmParams,
        scenarios: &ScenarioMarks,
        dense: Option<&DenseScenarios>,
        records: Records<'_>,
    ) -> Result<Pass, AdmissionReject> {
        let index = prices.index();
        let spec_kind = |id: InstrumentId| ledger.instrument_spec(id).map(|s| s.spec().kind);
        let fee = |instrument: InstrumentId, price: Ticks, qty: Lots| {
            ledger
                .max_fee(instrument, price, qty, index)
                .map(|f| f.get())
                .map_err(|_| other("fee"))
        };
        let cash = |instrument: InstrumentId, price: Ticks, qty: Lots| {
            ledger
                .order_cash(instrument, price, qty)
                .map_err(|_| other("cash"))
        };
        let sum = |a: i128, b: i128| a.checked_add(b).ok_or(other("reservation overflow"));
        let mut reserved = 0_i128;
        let mut orders = Vec::new();
        for e in own {
            match spec_kind(e.instrument) {
                Some(InstrumentKind::Spot) => {
                    if e.side == Side::Buy {
                        reserved = sum(reserved, cash(e.instrument, e.limit, e.leaves)?)?;
                        reserved = sum(reserved, fee(e.instrument, e.limit, e.leaves)?)?;
                    }
                }
                Some(k) => {
                    if matches!(k, InstrumentKind::Option { .. })
                        && Self::cash_funded(ledger, e.account, e.instrument, e.side)
                    {
                        reserved = sum(reserved, fee(e.instrument, e.limit, e.leaves)?)?;
                    }
                    orders.push(OrderRisk {
                        instrument: e.instrument,
                        side: ledger_side(e.side),
                        qty: e.leaves.0,
                        price: e.limit,
                    });
                }
                None => return Err(other("instrument not in the ledger")),
            }
        }
        if kind == InstrumentKind::Spot {
            // Only a spot buy reaches here (a sell returned above).
            reserved = sum(reserved, cash(order.instrument, limit, order.qty)?)?;
            reserved = sum(reserved, fee(order.instrument, limit, order.qty)?)?;
        } else {
            let risk = OrderRisk {
                instrument: order.instrument,
                side: ledger_side(order.side),
                qty: order.qty.0,
                price: limit,
            };
            let reducing: u64 = own
                .iter()
                .filter(|e| {
                    let q = ledger.position(order.account, order.instrument).q;
                    e.instrument == order.instrument
                        && match e.side {
                            Side::Buy => q < 0,
                            Side::Sell => q > 0,
                        }
                })
                .map(|e| e.leaves.0)
                .sum();
            // The ECON 11.2 per-instrument test is necessary; under netting
            // the order filled alone must also not raise requirement minus
            // collateral (XM3-13b). Otherwise it takes the normal test.
            if ledger
                .is_risk_reducing(order.account, &risk, reducing)
                .map_err(|_| other("risk reducing"))?
                && Self::reduces_risk(
                    ledger, order, &risk, &orders, prices, pm, scenarios, dense, &records,
                )
                .map_err(|_| other("scenario margin"))?
            {
                return Ok(Pass::Reducing);
            }
            reserved = sum(reserved, fee(order.instrument, limit, order.qty)?)?;
            orders.push(risk);
        }
        if view.state != AccountState::Healthy {
            return Err(AdmissionReject::ReduceOnly);
        }
        // The admission bound (E4): from the account's record where it
        // answers (step 4 of `docs/design/margin-incremental.md`), with a
        // margined candidate appended last and the replaced order out;
        // today's path otherwise. Debug builds compare the record's figure
        // with today's.
        let candidate =
            (kind != InstrumentKind::Spot).then_some(crate::scenario_incremental::OrderRec {
                instrument: order.instrument,
                buy: order.side == Side::Buy,
                qty: order.qty.0,
                price: limit,
            });
        let today = || {
            let positions = ledger.account_positions(order.account);
            scenario_margin::admission_figure_with(
                ledger,
                order.account,
                &positions,
                &orders,
                prices,
                pm,
                scenarios,
                dense,
            )
        };
        let record = (records.exact)(crate::scenario_terms::Change::Order {
            order: candidate,
            fill: None,
            replacing: records.replacing,
        })
        .map(|total| scenario_margin::admission_quanta(ledger, total));
        let required = match record {
            Some(figure) => {
                #[cfg(debug_assertions)]
                assert_eq!(
                    figure,
                    today(),
                    "the record's admission figure of account {} equals today's",
                    order.account
                );
                figure
            }
            None => today(),
        }
        .map_err(|_| other("scenario margin"))?;
        let available = view
            .collateral
            .checked_sub(reserved)
            .ok_or(other("collateral overflow"))?;
        if let Some(slot) = figures.as_mut() {
            *slot = Some(AdmissionFigures {
                required,
                available,
            });
        }
        if available >= required {
            Ok(Pass::Covered)
        } else {
            Err(AdmissionReject::InsufficientCollateral)
        }
    }

    /// The reducing test of [`scenario_margin::reduces_risk`]: `d + filled
    /// <= before`, unrounded, with `before` (E2: the positions held and the
    /// resting orders) and `filled` (E3: the candidate filled, the resting
    /// orders kept) from the account's record where both answer (step 3 of
    /// `docs/design/margin-incremental.md`), and `d` the candidate's loss
    /// alone against the positions held, unclamped. Otherwise today's path.
    /// In debug builds the record's values and verdict are compared with
    /// today's.
    #[expect(clippy::too_many_arguments, reason = "the test's inputs")]
    fn reduces_risk(
        ledger: &Ledger,
        order: &NewOrder,
        risk: &OrderRisk,
        resting: &[OrderRisk],
        prices: &impl Prices,
        pm: &scenario_margin::PmParams,
        scenarios: &ScenarioMarks,
        dense: Option<&DenseScenarios>,
        records: &Records<'_>,
    ) -> Result<bool, scenario_margin::PmError> {
        use crate::scenario_incremental::OrderRec;
        use crate::scenario_terms::Change;
        let held = ledger.account_positions(order.account);
        let candidate = OrderRec {
            instrument: risk.instrument,
            buy: risk.side == LedgerSide::Buy,
            qty: risk.qty,
            price: risk.price,
        };
        let replacing = records.replacing;
        let before = (records.exact)(Change::Order {
            order: None,
            fill: None,
            replacing,
        });
        let filled = (records.exact)(Change::Order {
            order: None,
            fill: Some(candidate),
            replacing,
        });
        let (Some(before), Some(filled)) = (before, filled) else {
            return scenario_margin::reduces_risk_with(
                ledger,
                order.account,
                &held,
                risk,
                resting,
                prices,
                pm,
                scenarios,
                dense,
            );
        };
        let d =
            scenario_margin::collateral_losses(ledger, &held, std::slice::from_ref(risk), prices)?
                .first()
                .copied()
                .unwrap_or(Decimal::ZERO);
        let verdict = d
            .checked_add(filled)
            .ok_or(scenario_margin::PmError::Range)?
            <= before;
        #[cfg(debug_assertions)]
        {
            let mut after = held.clone();
            let q = i64::try_from(risk.qty).map_err(|_| scenario_margin::PmError::Range)?;
            let h = after.entry(risk.instrument).or_insert(0);
            *h = if candidate.buy { *h + q } else { *h - q };
            after.retain(|_, q| *q != 0);
            let today = |p: &std::collections::BTreeMap<InstrumentId, i64>| {
                scenario_margin::admission_exact(
                    ledger,
                    order.account,
                    p,
                    resting,
                    prices,
                    pm,
                    scenarios,
                    dense,
                )
            };
            assert_eq!(
                (Ok(before), Ok(filled)),
                (today(&held), today(&after)),
                "the record's E2 and E3 of account {} equal today's",
                order.account
            );
            assert_eq!(
                Ok(verdict),
                scenario_margin::reduces_risk_with(
                    ledger,
                    order.account,
                    &held,
                    risk,
                    resting,
                    prices,
                    pm,
                    scenarios,
                    dense,
                ),
                "the record's reducing verdict equals today's"
            );
        }
        Ok(verdict)
    }

    fn hook(&mut self, owner: Owner, t: SimTime) -> Result<(), AdmissionReject> {
        // A liquidation order is privileged (ADR 0014 section 3): no rate
        // limit and no pre-trade check. Only the core builds that owner.
        if owner == Owner::Liquidation {
            self.pending = None;
            return Ok(());
        }
        if !self.admit_rate(owner, t) {
            return Err(AdmissionReject::RateLimited);
        }
        // Fail closed: without a verdict prepared by `apply_admitted`, the
        // gate admits nothing.
        self.pending
            .take()
            .unwrap_or(Err(AdmissionReject::Other("no admission verdict")))
    }
}

/// How an order passed [`Gate::check_pm`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// As risk-reducing: its loss is still to be tested.
    Reducing,
    /// By the admission inequality, which counts its loss.
    Covered,
}

/// The account's record as `check_pm` reads it: an evaluation's exact
/// figure (`None` where the record does not answer), and the order a
/// replace takes out.
struct Records<'a> {
    exact: &'a dyn Fn(crate::scenario_terms::Change) -> Option<Decimal>,
    replacing: Option<xynthex_types::OrderId>,
}

impl Admission for Gate {
    type Hold = ();

    fn reserve(
        &mut self,
        order: &NewOrder,
        _limit: Ticks,
        t: SimTime,
    ) -> Result<(), AdmissionReject> {
        self.hook(order.owner, t)
    }

    fn resize(
        &mut self,
        entry: &OrderEntry,
        _price: Ticks,
        _qty: Lots,
        t: SimTime,
    ) -> Result<(), AdmissionReject> {
        self.hook(entry.owner, t)
    }

    fn commit(&mut self, (): (), _entry: &OrderEntry) {}

    fn rollback(&mut self, (): ()) {}

    fn closes_position(&self, _order: &NewOrder) -> bool {
        self.closing
    }

    fn reduce_only_position(&self) -> Option<i64> {
        self.reduce_only_position
    }

    fn wrong_leg(&self) -> bool {
        self.wrong_leg
    }

    fn price_band(&self) -> Option<PriceBand> {
        self.price_band
    }

    fn loss_limit(&self) -> Option<Ticks> {
        self.loss_limit
    }
}

impl LedgeredExchange<Gate> {
    /// Turns the M2 admission aggregates on or off
    /// ([`Gate::set_admission_aggregates`]).
    pub fn set_admission_aggregates(&mut self, on: bool) {
        self.exchange_mut()
            .admission_mut()
            .set_admission_aggregates(on);
    }

    /// Notes that the published mark of `id` was written, for a host that
    /// publishes marks without the venue (the venue does it itself).
    pub fn mark_written(&mut self, id: InstrumentId) {
        self.exchange_mut().admission_mut().mark_changed(id);
    }

    /// An evaluation site's sync of the incremental scenario records: the
    /// journals of the ledger and the order table are drained into the
    /// gate's records (under every rule, so they stay small), and in debug
    /// builds, under the scenario rule, `account`'s record is checked
    /// against a fresh read (the oracle of
    /// `docs/design/margin-incremental.md` section 6).
    pub(crate) fn pm_sync(&self, account: Option<AccountId>, prices: &impl Prices) {
        let gate = self.exchange().admission();
        let mut pm = gate.pm.borrow_mut();
        let (ledger, table) = (self.ledger(), self.exchange().table());
        let positions = ledger.take_dirty_positions();
        let orders = table.take_dirty();
        {
            let mut m2 = gate.m2.borrow_mut();
            if m2.is_on() && gate.rule.pm().is_none() {
                m2.note(table, &positions, &orders);
            }
        }
        gate.valuation.borrow_mut().note(&positions);
        pm.sync(ledger, table, prices, positions, orders);
        if cfg!(debug_assertions)
            && gate.rule.pm().is_some()
            && let Some(account) = account
        {
            pm.check(ledger, table, prices, account);
            if let MarginRule::ScenarioPm(params) = &gate.rule {
                let env = crate::scenario_terms::Env {
                    ledger,
                    prices,
                    pm: params,
                    dense: &gate.dense,
                };
                use crate::scenario_terms::Change;
                // E1 (positions only) and E2 (with the resting orders).
                pm.check_terms(
                    &env,
                    table,
                    account,
                    &[(Change::None, true), (Change::None, false)],
                );
            }
        }
    }

    /// The collateral view of `account` (E1; step 2 of
    /// `docs/design/margin-incremental.md`): the one way an evaluation
    /// site reads it. It syncs the records first (so no site can read
    /// them stale), then takes the `im` and `mm` terms from the account's
    /// record where it answers and the fast figures are on, from today's
    /// path otherwise; in debug builds the record's answer is compared
    /// with today's. Under M2 with the fast figures and the admission
    /// aggregates on, the whole view is built from the account's valuation
    /// record (XM8-22), and debug builds compare it with the fold.
    /// `previous` is the account's state at its last view.
    ///
    /// # Errors
    ///
    /// As [`scenario_margin::collateral_view_with`].
    pub(crate) fn pm_view(
        &self,
        account: AccountId,
        prices: &impl Prices,
        params: &MarginParams,
        previous: Option<AccountState>,
    ) -> Result<crate::ledger::collateral::CollateralView, scenario_margin::PmError> {
        self.pm_sync(Some(account), prices);
        let gate = self.exchange().admission();
        let record = match &gate.rule {
            MarginRule::ScenarioPm(pm) if gate.fast => {
                let env = crate::scenario_terms::Env {
                    ledger: self.ledger(),
                    prices,
                    pm,
                    dense: &gate.dense,
                };
                gate.pm
                    .borrow_mut()
                    .e1(&env, self.exchange().table(), account)
            }
            _ => None,
        };
        // Under M2 with the admission aggregates on (the venue's, whose
        // host reports every mark write) the valuation records answer
        // (XM8-22); the fold is the reference, compared in debug builds.
        // A host with them off keeps the fold, and owes no mark writes.
        if gate.rule.pm().is_none() && gate.fast && gate.m2.borrow().is_on() {
            let sums = gate
                .valuation
                .borrow_mut()
                .sums(self.ledger(), account, prices, params);
            if let Some(sums) = sums {
                let view = self
                    .ledger()
                    .collateral_view_of_sums(account, prices, params, previous, sums)
                    .map_err(|e| scenario_margin::PmError::Ledger(e.to_string()));
                if cfg!(debug_assertions) {
                    let fold = scenario_margin::collateral_view_from(
                        self.ledger(),
                        account,
                        prices,
                        params,
                        &gate.rule,
                        &gate.scenarios,
                        gate.fast_table(),
                        None,
                        previous,
                    );
                    assert_eq!(
                        view, fold,
                        "the valuation record of account {account} equals the fold"
                    );
                }
                return view;
            }
        }
        scenario_margin::collateral_view_from(
            self.ledger(),
            account,
            prices,
            params,
            &gate.rule,
            &gate.scenarios,
            gate.fast_table(),
            record,
            previous,
        )
    }

    /// The step 1b oracle of the order-dependent evaluations (debug builds,
    /// scenario rule): E2 without the replaced order, E3 (the candidate
    /// filled) and E4 (the candidate appended last), each from the records
    /// against today's path. A spot candidate is not a margined order:
    /// only E2 and E4 without it are compared.
    fn pm_oracle_order(
        &self,
        order: &NewOrder,
        limit: Ticks,
        replacing: Option<OrderEntry>,
        prices: &impl Prices,
    ) {
        let gate = self.exchange().admission();
        let MarginRule::ScenarioPm(params) = &gate.rule else {
            return;
        };
        let (ledger, table) = (self.ledger(), self.exchange().table());
        let env = crate::scenario_terms::Env {
            ledger,
            prices,
            pm: params,
            dense: &gate.dense,
        };
        use crate::scenario_incremental::OrderRec;
        use crate::scenario_terms::Change;
        let spot = ledger
            .instrument_spec(order.instrument)
            .is_none_or(|s| s.spec().kind == InstrumentKind::Spot);
        let replacing = replacing.map(|e| e.id);
        let candidate = (!spot).then_some(OrderRec {
            instrument: order.instrument,
            buy: order.side == Side::Buy,
            qty: order.qty.0,
            price: limit,
        });
        let mut changes = vec![(
            Change::Order {
                order: None,
                fill: None,
                replacing,
            },
            false,
        )];
        if let Some(c) = candidate {
            changes.push((
                Change::Order {
                    order: None,
                    fill: Some(c),
                    replacing,
                },
                false,
            ));
            changes.push((
                Change::Order {
                    order: Some(c),
                    fill: None,
                    replacing,
                },
                false,
            ));
        }
        gate.pm
            .borrow_mut()
            .check_terms(&env, table, order.account, &changes);
    }

    /// [`LedgeredExchange::apply`] with the XM2-11 admission: the pre-trade
    /// verdict of a new order or a replace is computed first and applied by
    /// the gate inside the order flow.
    pub fn apply_admitted(
        &mut self,
        seq: Seq,
        t: SimTime,
        input: &CoreInput,
        prices: impl Fn(InstrumentId) -> FillPrices + Copy,
    ) -> Vec<CoreOutput> {
        self.apply_admitted_from(seq, t, input, 0, prices)
    }

    /// [`LedgeredExchange::apply_admitted`] with execution indices from
    /// `base` ([`LedgeredExchange::apply_from`]).
    pub fn apply_admitted_from(
        &mut self,
        seq: Seq,
        t: SimTime,
        input: &CoreInput,
        base: u32,
        prices: impl Fn(InstrumentId) -> FillPrices + Copy,
    ) -> Vec<CoreOutput> {
        let verdict = self.verdict(input, &Published(prices));
        let closing = self.closes_position(input);
        let position = self.reduce_only_position_of(input);
        let band = self.price_band_of(input, &Published(prices));
        let wrong_leg = self.names_wrong_leg(input);
        let gate = self.exchange_mut().admission_mut();
        (gate.pending, gate.closing, gate.reduce_only_position) = (verdict, closing, position);
        gate.price_band = band;
        gate.wrong_leg = wrong_leg;
        let out = self.apply_from(seq, t, input, base, prices);
        let gate = self.exchange_mut().admission_mut();
        (gate.pending, gate.closing, gate.reduce_only_position) = (None, false, None);
        gate.wrong_leg = false;
        (gate.price_band, gate.loss_limit) = (None, None);
        out
    }

    /// The price band of the instrument of `input`, a new order or a
    /// replace (ADR 0027), if it has a published mark:
    /// [`PriceBand::around`] the mark of a linear instrument (spot, future,
    /// perpetual), [`PriceBand::around_option`] an option's (QA N32). A
    /// liquidation order on an option has none: its plan's limit, a share
    /// of the option's mark, may pass 5 % of the index.
    fn price_band_of(&self, input: &CoreInput, prices: &impl Prices) -> Option<PriceBand> {
        if !self.exchange().admission().banded {
            return None;
        }
        let (instrument, owner) = match input {
            CoreInput::Order(OrderCommand::New(o)) => (o.instrument, o.owner),
            CoreInput::Order(OrderCommand::Replace(r)) => {
                (self.exchange().table().get(r.order)?.instrument, r.owner)
            }
            _ => return None,
        };
        let spec = self.exchange().router().slot(instrument)?.spec.spec();
        let mark = prices.mark(instrument)?;
        if matches!(spec.kind, InstrumentKind::Option { .. }) {
            if owner == Owner::Liquidation {
                return None;
            }
            return PriceBand::around_option(mark, prices.index(), spec.tick);
        }
        PriceBand::around(mark, spec.tick)
    }

    /// Whether `input` is a new order that names a leg its account or
    /// instrument does not have, or names none where it must (ADR 0028).
    fn names_wrong_leg(&self, input: &CoreInput) -> bool {
        let CoreInput::Order(OrderCommand::New(o)) = input else {
            return false;
        };
        // The core closes the leg the net position is on, and names none.
        o.owner != Owner::Liquidation
            && self.leg_required(o.account, o.instrument) != o.flags.leg.is_some()
    }

    /// Whether an order of `account` on `instrument` must name a leg: the
    /// account is hedged and the instrument is a derivative (ADR 0028).
    pub(crate) fn leg_required(&self, account: AccountId, instrument: InstrumentId) -> bool {
        self.ledger().is_hedged(account)
            && self
                .ledger()
                .instrument_spec(instrument)
                .is_some_and(|s| s.spec().kind != InstrumentKind::Spot)
    }

    /// The account's signed position on the instrument of `input` when it
    /// is a new order that may only reduce or a replace of one (issue #21),
    /// or the leg's when it names one (ADR 0028); `None` otherwise.
    fn reduce_only_position_of(&self, input: &CoreInput) -> Option<i64> {
        let (account, instrument, leg) = match input {
            CoreInput::Order(OrderCommand::New(o)) if o.flags.only_reduces(o.side) => {
                (o.account, o.instrument, o.flags.leg)
            }
            CoreInput::Order(OrderCommand::Replace(r)) => {
                let e = self.exchange().table().get(r.order)?;
                if !e.flags.only_reduces(e.side) {
                    return None;
                }
                (e.account, e.instrument, e.flags.leg)
            }
            _ => return None,
        };
        Some(self.ledger().closable_q(account, instrument, leg))
    }

    /// Whether `input` is a new order that may close a position below
    /// `min_qty` (the dust close, CORE 8.3.5): it is immediate (market, or
    /// a limit IOC or FOK), so it never rests; its side reduces the
    /// account's position on the instrument; and its quantity is at most
    /// the position's size. It can neither open nor flip a position, and
    /// a liquidation order (IOC) for a position below the minimum passes.
    fn closes_position(&self, input: &CoreInput) -> bool {
        let CoreInput::Order(OrderCommand::New(order)) = input else {
            return false;
        };
        let q = self
            .ledger()
            .closable_q(order.account, order.instrument, order.flags.leg);
        let reduces = match order.side {
            Side::Buy => q < 0,
            Side::Sell => q > 0,
        };
        immediate(order) && reduces && order.qty.0 <= q.unsigned_abs()
    }

    /// `account`'s M2 admission sums `(RES, DV, IM)` from its record,
    /// synced now, and from a record built from scratch, for tests that
    /// compare them; `None` with the aggregates off or where they do not
    /// answer (a line without a mark, an overflow).
    #[doc(hidden)]
    pub fn admission_sums(
        &mut self,
        account: AccountId,
        prices: impl Fn(InstrumentId) -> FillPrices + Copy,
    ) -> Option<[(i128, i128, i128); 2]> {
        let prices = Published(prices);
        self.pm_sync(None, &prices);
        let gate = self.exchange().admission();
        let margin = gate.margin;
        gate.m2.borrow_mut().sums(
            self.ledger(),
            self.exchange().table(),
            account,
            &prices,
            &margin,
        )
    }

    /// The figures behind [`LedgeredExchange::admission_verdict`] on `input` (XM8-14):
    /// `None` where the verdict compares none (risk reducing, reduce only,
    /// not an order). For the preview vectors the clients check against.
    pub fn admission_figures(
        &mut self,
        input: &CoreInput,
        prices: impl Fn(InstrumentId) -> FillPrices + Copy,
    ) -> Option<AdmissionFigures> {
        self.exchange_mut().admission_mut().figures = Some(None);
        let _ = self.verdict(input, &Published(prices));
        let gate = self.exchange_mut().admission_mut();
        gate.loss_limit = None;
        gate.figures.take().flatten()
    }

    /// The pre-trade verdict on `input` alone, as
    /// [`LedgeredExchange::apply_admitted`] computes it before the order
    /// flow, without applying it (benchmarks of the admission cost).
    pub fn admission_verdict(
        &mut self,
        input: &CoreInput,
        prices: impl Fn(InstrumentId) -> FillPrices + Copy,
    ) -> Option<Result<(), AdmissionReject>> {
        let verdict = self.verdict(input, &Published(prices));
        self.exchange_mut().admission_mut().loss_limit = None;
        verdict
    }

    fn verdict(
        &mut self,
        input: &CoreInput,
        prices: &impl Prices,
    ) -> Option<Result<(), AdmissionReject>> {
        let CoreInput::Order(command) = input;
        let (order, replacing) = match command {
            OrderCommand::New(order) => (*order, None),
            OrderCommand::Replace(replace) => {
                let entry = self.exchange().table().get(replace.order).copied()?;
                if entry.owner != replace.owner {
                    return None;
                }
                let order = NewOrder {
                    flags: crate::orders::OrderFlags::NONE,
                    owner: entry.owner,
                    account: entry.account,
                    cl_ord_id: entry.cl_ord_id,
                    instrument: entry.instrument,
                    side: entry.side,
                    qty: replace.qty,
                    kind: OrderKind::Limit {
                        price: replace.price,
                        tif: entry.tif,
                    },
                };
                (order, Some(entry))
            }
            OrderCommand::Cancel(_) | OrderCommand::MassCancel(_) => return None,
        };
        let slot = self.exchange().router().slot(order.instrument)?;
        if slot.status != InstrumentStatus::Active || order.qty == Lots(0) {
            return None;
        }
        let limit = limit_of(&order, &slot.book, slot.collar_ticks)?;
        // The price a risk-reducing order's loss is tested at (QA N32): an
        // immediate order trades no worse than the band allows.
        let tests_loss = self.exchange().admission().rule.tests_reducing_loss();
        let bounded = if tests_loss && immediate(&order) {
            self.price_band_of(input, prices)
                .map_or(limit, |b| b.clip(order.side, limit))
        } else {
            limit
        };
        // An evaluation site: the check reads the account's figures; its
        // collateral view (E1) is read through the records.
        let gate = self.exchange().admission();
        let (margin, previous) = (gate.margin, gate.states.get(&order.account).copied());
        let view = self.pm_view(order.account, prices, &margin, previous);
        if cfg!(debug_assertions) {
            self.pm_oracle_order(&order, limit, replacing, prices);
        }
        // Under M2, the aggregates answer where they can (ADR 0018); the
        // full path below is the reference, and in debug builds every
        // answer is compared with it.
        let answer = match &view {
            // The figures come from the full path (`admission_figures`).
            Ok(v) if gate.rule.pm().is_none() && gate.figures.is_none() => {
                gate.m2.borrow_mut().answer(
                    self.ledger(),
                    self.exchange().table(),
                    &order,
                    limit,
                    tests_loss.then_some(bounded),
                    replacing,
                    prices,
                    &margin,
                    v,
                )
            }
            _ => None,
        };
        if let Some(answer) = answer {
            if let Ok(v) = &view {
                self.exchange_mut()
                    .admission_mut()
                    .states
                    .insert(order.account, v.state);
            }
            if cfg!(debug_assertions) {
                let full = self.full_check(&order, limit, bounded, replacing, prices, view);
                assert_eq!(
                    answer, full,
                    "M2 aggregates against the full path: {order:?}"
                );
            }
            return Some(answer);
        }
        let verdict = self.full_check(&order, limit, bounded, replacing, prices, view);
        // Clipped to what the account can pay, the order must still reach
        // the opposite side; if it does not, nothing could trade.
        if let Some(payable) = self.exchange().admission().loss_limit
            && !self
                .exchange()
                .router()
                .slot(order.instrument)
                .is_some_and(|s| crate::exchange::would_cross(&s.book, order.side, payable))
        {
            self.exchange_mut().admission_mut().loss_limit = None;
            return Some(Err(AdmissionReject::InsufficientCollateral));
        }
        Some(verdict)
    }

    /// The full path of the pre-trade check (the reference of ADR 0018).
    fn full_check(
        &mut self,
        order: &NewOrder,
        limit: Ticks,
        bounded: Ticks,
        replacing: Option<OrderEntry>,
        prices: &impl Prices,
        view: Result<crate::ledger::collateral::CollateralView, scenario_margin::PmError>,
    ) -> Result<(), AdmissionReject> {
        // Only the account's own orders reach the check, which filters by
        // account anyway (XM3-18b: no copy of the whole table per input).
        let resting: Vec<OrderEntry> = self
            .exchange()
            .table()
            .iter()
            .filter(|e| e.account == order.account)
            .copied()
            .collect();
        let (exchange, ledger) = self.parts();
        exchange.admission_mut().check(
            ledger, &resting, order, limit, bounded, replacing, prices, view,
        )
    }
}
