//! The participant metrics (DES-METRICS sections 3 to 5): the adapter from
//! the tape to the records of market-maker-rs `backtest::evaluation`, and
//! the ledger side the attribution is reconciled against.
//!
//! Every record comes from a [`Step`]: the listing input names the
//! instruments, the `Fill`, `Accepted`, `Replaced`, `Done` and `AdlClose`
//! outputs give the trades and orders, `Mark` and `Index` the reference
//! prices, `Funding` and `Expiry` the lanes of their flows, and the journal
//! frames every cash amount (a `Posting` output repeats a journal entry and
//! is not read). No core or agent state is read.
//!
//! The ledger side of a lane is rebuilt from the journal alone (section
//! 3.5): its cash flows, plus `X_end * m_end - basis_end` less the opening
//! value, the basis of a future or perp rebuilt by the ECON 10.3 rule. The
//! attribution of market-maker-rs is computed from the fills at their full
//! cash. The two are independent, and their difference is the residual.

use std::collections::BTreeMap;

use market_maker_rs::backtest::evaluation::{
    AccountAttribution, AccountBooks, AccountFlow, AccountInput, FlowKind, LaneFill, LaneFunding,
    LaneKind, LaneMark, LaneQualityReport, LaneQualitySpec, LaneRecords, LaneRole, LaneSequence,
    LaneTransfer, LedgerTotals, Liquidity as MmLiquidity, Opening, OrderEnd, OrderRecord,
    OrderStats, Residuals, Settlement, TimeUnit, Window, attribute_account, lane_fill_quality,
};
use market_maker_rs::execution::Action;
use xynthex_core::exchange::CoreInput;
use xynthex_core::ledger::{Asset, Cause, JournalEntry, LedgerAccount, LedgerInput, Refs};
use xynthex_core::orders::{OrderCommand, Owner, Side};
use xynthex_core::outputs::{CoreOutput, Liquidity, Terminal};
use xynthex_core::venue::{VenueInput, VenueOutput, VenueStep};
use xynthex_types::{
    AccountId, Decimal, Exact, ExecId, InstrumentId, InstrumentKind, Lots, OptionRight, Rounding,
    SimTime, Ticks, ValidatedSpec,
};

use crate::MetricsError;
use crate::tape::Step;

/// The declared parameters of the participant metrics (DES-METRICS
/// sections 3.1 and 4, "Sampling").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnlParams {
    /// The role of a lane the manifest names; any other lane is quoted.
    pub roles: BTreeMap<(AccountId, InstrumentId), LaneRole>,
    /// Markout horizons, in nanoseconds; each positive.
    pub horizons: Vec<u64>,
    /// The reference price intervals of the run: `D_max` of a lane, the
    /// longest delay of `m_H` after `t_f + H` (section 4, "Sampling").
    pub intervals: Intervals,
}

/// The reference price interval of each lane kind, in nanoseconds
/// (DES-METRICS 4, "Sampling"): the default `D_max` of a lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Intervals {
    /// The index interval: spot lanes.
    pub index: u64,
    /// The mark interval: future and perp lanes.
    pub mark: u64,
    /// `option_mark_interval`: option lanes. A horizon below it is refused
    /// on an option lane.
    pub option_mark: u64,
}

impl Default for Intervals {
    /// 1 s each, the default reference parameters (ECON 4, 5).
    fn default() -> Self {
        Self {
            index: 1_000_000_000,
            mark: 1_000_000_000,
            option_mark: 1_000_000_000,
        }
    }
}

impl Intervals {
    /// `D_max` of a lane of `kind`.
    #[must_use]
    pub fn of(&self, kind: InstrumentKind) -> u64 {
        match kind {
            InstrumentKind::Spot => self.index,
            InstrumentKind::Option { .. } => self.option_mark,
            _ => self.mark,
        }
    }
}

impl Default for PnlParams {
    /// The defaults of section 4: horizons of 1 s, 10 s and 60 s, and each
    /// lane's `D_max` its reference price interval, 1 s by default.
    fn default() -> Self {
        Self {
            roles: BTreeMap::new(),
            horizons: vec![1_000_000_000, 10_000_000_000, 60_000_000_000],
            intervals: Intervals::default(),
        }
    }
}

/// One lane's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneResult {
    /// The instrument.
    pub instrument: InstrumentId,
    /// Its role.
    pub role: LaneRole,
    /// The attribution of market-maker-rs.
    pub attribution: market_maker_rs::backtest::evaluation::LaneAttribution,
    /// The part of `spread_capture` earned on liquidation fills.
    pub liquidation_spread: Decimal,
    /// The ledger side: net result and final position, in contracts.
    pub ledger: (Decimal, Decimal),
    /// Fills.
    pub fills: u64,
    /// Units of the underlying filled.
    pub volume: Decimal,
    /// Order counts and ratios.
    pub orders: market_maker_rs::backtest::evaluation::OrderStats,
    /// The order counts and ratios of the orders that rested at least once
    /// and of those that never rested (DES-METRICS 5, "Breakdown").
    pub orders_by_resting: [market_maker_rs::backtest::evaluation::OrderStats; 2],
    /// Orders rejected at admission.
    pub rejected: u64,
    /// Orders reduced by a replace and then filled; they end filled for
    /// their fillable quantity (DES-METRICS 9).
    pub reduced_then_filled: u64,
    /// Fills and transfers at the instant of a mark that follows them on
    /// the tape. They are applied in tape order (DES-METRICS 9); the count
    /// says how many records the order within one instant decides.
    pub tape_order: u64,
    /// Fill quality, one per horizon.
    pub quality: Vec<LaneQualityReport>,
}

/// One account's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountResult {
    /// The account.
    pub account: AccountId,
    /// Its lanes, by instrument.
    pub lanes: Vec<LaneResult>,
    /// The attribution of the account, totals per role included.
    pub attribution: AccountAttribution,
    /// The account flows outside the lanes (`account_transfers`).
    pub account_transfers: Decimal,
    /// The ledger's net result of the account.
    pub ledger_net: Decimal,
    /// Attributed minus booked.
    pub residuals: Residuals,
    /// Fill quality over all the account's lanes, one per horizon
    /// (DES-METRICS 4, "Aggregation"): the means recomputed from the sums
    /// of its lanes.
    pub quality: Vec<GroupQuality>,
    /// The order counts of all lanes, for the orders that rested at least
    /// once and for those that never rested (DES-METRICS 5).
    pub orders_by_resting: [OrderStats; 2],
    /// The rounding of the ledger's own equity (DES-METRICS 3.5).
    pub equity_rounding: EquityRounding,
}

/// The ledger's own equity rounds `upnl` half to even per lane
/// (DES-METRICS 3.5, last paragraph; ECON 10.3): its difference to the
/// exact value and the bound the gate checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EquityRounding {
    /// Rounded minus exact, summed over the open derivative lanes and the
    /// XYZ balance, in USDC.
    pub rounding: Decimal,
    /// Half a quantum per open derivative lane plus half a quantum for a
    /// non zero XYZ balance.
    pub bound: Decimal,
    /// The open derivative lanes.
    pub open_lanes: u64,
}

impl EquityRounding {
    /// `|rounding| <= bound`, the gate's check.
    #[must_use]
    pub fn within_bound(&self) -> bool {
        self.rounding.abs() <= self.bound
    }
}

/// Fill quality of a group of lanes at one horizon (DES-METRICS 4,
/// "Aggregation"), as market-maker-rs gives one lane's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupQuality {
    /// The horizon, in nanoseconds.
    pub horizon: u64,
    /// All, buys, sells, maker, taker.
    pub sides: [crate::results::Side; 5],
    /// Fills left out (liquidation fills).
    pub flagged: u64,
}

/// The running sums of one side, as market-maker-rs keeps them.
#[derive(Debug, Clone, Copy, Default)]
struct QualitySums {
    fills: u64,
    measured: u64,
    volume: Decimal,
    // `sum q s (m_H - p)`.
    markout: Decimal,
    // `sum q s (m_f - p)`.
    capture: Decimal,
}

impl QualitySums {
    fn record(
        &mut self,
        units: Decimal,
        price: Decimal,
        side: Decimal,
        at_fill: Decimal,
        at_horizon: Option<Decimal>,
    ) -> Result<(), MetricsError> {
        iadd(&mut self.fills, 1, "fills")?;
        let Some(at_horizon) = at_horizon else {
            return Ok(());
        };
        iadd(&mut self.measured, 1, "fills")?;
        self.volume = add(self.volume, units, "measured volume")?;
        let signed = mul(side, units, "fill quality")?;
        let later = mul(signed, sub(at_horizon, price, "markout")?, "markout")?;
        self.markout = add(self.markout, later, "markout")?;
        let now = mul(signed, sub(at_fill, price, "capture")?, "capture")?;
        self.capture = add(self.capture, now, "capture")?;
        Ok(())
    }

    fn plus(&self, o: &Self) -> Result<Self, MetricsError> {
        let mut s = *self;
        iadd(&mut s.fills, o.fills, "fills")?;
        iadd(&mut s.measured, o.measured, "fills")?;
        s.volume = add(s.volume, o.volume, "measured volume")?;
        s.markout = add(s.markout, o.markout, "markout")?;
        s.capture = add(s.capture, o.capture, "capture")?;
        Ok(s)
    }

    // The means as market-maker-rs computes them: the unrounded quotient.
    fn finish(&self) -> Result<crate::results::Side, MetricsError> {
        let two = Decimal::TWO;
        let per_unit = |sum: Decimal| -> Result<Option<Decimal>, MetricsError> {
            if self.measured == 0 {
                return Ok(None);
            }
            sum.checked_div(self.volume)
                .map(Some)
                .ok_or_else(|| inexact("fill quality mean"))
        };
        let twice_markout = mul(two, self.markout, "realized spread")?;
        let twice_capture = mul(two, self.capture, "effective spread")?;
        let impact = sub(twice_capture, twice_markout, "price impact")?;
        Ok(crate::results::Side {
            fills: self.fills,
            measured: self.measured,
            excluded: self.fills.saturating_sub(self.measured),
            measured_volume: self.volume,
            signed_markout: per_unit(self.markout)?,
            realized_spread: per_unit(twice_markout)?,
            effective_spread: per_unit(twice_capture)?,
            price_impact: per_unit(impact)?,
        })
    }
}

/// The stored form of a market-maker-rs side.
pub(crate) fn side_of(
    s: &market_maker_rs::backtest::evaluation::SideQuality,
) -> crate::results::Side {
    crate::results::Side {
        fills: s.fills,
        measured: s.measured,
        excluded: s.excluded,
        measured_volume: s.measured_volume,
        signed_markout: s.signed_markout,
        realized_spread: s.realized_spread,
        effective_spread: s.effective_spread,
        price_impact: s.price_impact,
    }
}

/// The sums of one lane at one horizon and delay, by the rule of
/// market-maker-rs `lane_fill_quality`: the mark in force at the fill (the
/// opening price before the first), and the last mark of the first instant
/// at or after `t_f + H`, at most `delay` late.
fn lane_sums(
    fills: &[LaneFill],
    marks: &[LaneMark],
    opening: Option<Decimal>,
    multiplier: Decimal,
    horizon: u64,
    delay: u64,
) -> Result<([QualitySums; 5], u64), MetricsError> {
    let mut sums = [QualitySums::default(); 5];
    let mut flagged = 0_u64;
    for fill in fills {
        if fill.excluded_from_quality {
            iadd(&mut flagged, 1, "flagged")?;
            continue;
        }
        let t = fill.time;
        let due = t.checked_add(horizon).ok_or_else(|| inexact("horizon"))?;
        let latest = due.checked_add(delay).ok_or_else(|| inexact("horizon"))?;
        let in_force = marks.partition_point(|m| m.time <= t);
        let at_fill = in_force
            .checked_sub(1)
            .and_then(|i| marks.get(i))
            .map(|m| m.price)
            .or(opening)
            .ok_or_else(|| inexact("mark at fill"))?;
        let next = marks.partition_point(|m| m.time < due);
        let at_horizon = marks
            .get(next)
            .filter(|m| m.time <= latest)
            .map(|first| marks.partition_point(|m| m.time <= first.time))
            .and_then(|end| end.checked_sub(1))
            .and_then(|last| marks.get(last))
            .map(|m| m.price);
        let (side, side_group) = if fill.side == Action::Buy {
            (Decimal::ONE, 1)
        } else {
            (Decimal::NEGATIVE_ONE, 2)
        };
        let units = mul(fill.quantity, multiplier, "fill size")?;
        let liquidity_group = match fill.liquidity {
            MmLiquidity::Maker => 3,
            // Taker; the enum is non exhaustive.
            _ => 4,
        };
        for group in [0, side_group, liquidity_group] {
            sums[group].record(units, fill.price, side, at_fill, at_horizon)?;
        }
    }
    Ok((sums, flagged))
}

/// The order counts of `orders` that `keep` selects, by the rule of
/// market-maker-rs (`order_stats`): filled quantity from the fills' order
/// ids, liquidation orders apart.
fn order_stats(
    orders: &[OrderRecord],
    fills: &[LaneFill],
    multiplier: Decimal,
    keep: impl Fn(u64) -> bool,
) -> Result<OrderStats, MetricsError> {
    let mut filled: BTreeMap<u64, Decimal> = BTreeMap::new();
    for f in fills {
        if let Some(id) = f.order_id {
            let sum = filled.entry(id).or_default();
            *sum = add(*sum, f.quantity, "filled quantity")?;
        }
    }
    let mut stats = OrderStats::default();
    for o in orders.iter().filter(|o| keep(o.id)) {
        if o.liquidation {
            iadd(&mut stats.liquidation_orders, 1, "orders")?;
            continue;
        }
        let done = filled.get(&o.id).copied().unwrap_or_default();
        iadd(&mut stats.orders, 1, "orders")?;
        if !done.is_zero() {
            iadd(&mut stats.filled_orders, 1, "orders")?;
        }
        let offered = mul(
            add(o.accepted_quantity, o.replace_increase, "offered quantity")?,
            multiplier,
            "offered quantity",
        )?;
        stats.accepted_quantity = add(stats.accepted_quantity, offered, "offered quantity")?;
        let done = mul(done, multiplier, "filled quantity")?;
        stats.filled_quantity = add(stats.filled_quantity, done, "filled quantity")?;
        iadd(
            &mut stats.accepted_replaces,
            o.accepted_replaces,
            "replaces",
        )?;
        let count = match o.end_state {
            OrderEnd::Filled => &mut stats.ended_filled,
            OrderEnd::Cancelled => &mut stats.ended_cancelled,
            OrderEnd::Expired => &mut stats.ended_expired,
            // Open; the enum is non exhaustive.
            _ => &mut stats.ended_open,
        };
        iadd(count, 1, "orders")?;
    }
    Ok(stats)
}

/// `a + b`, field by field.
pub(crate) fn plus_stats(a: &OrderStats, b: &OrderStats) -> Result<OrderStats, MetricsError> {
    let mut s = *a;
    for (x, y) in [
        (&mut s.orders, b.orders),
        (&mut s.filled_orders, b.filled_orders),
        (&mut s.accepted_replaces, b.accepted_replaces),
        (&mut s.ended_filled, b.ended_filled),
        (&mut s.ended_cancelled, b.ended_cancelled),
        (&mut s.ended_expired, b.ended_expired),
        (&mut s.ended_open, b.ended_open),
        (&mut s.liquidation_orders, b.liquidation_orders),
    ] {
        iadd(x, y, "orders")?;
    }
    s.accepted_quantity = add(s.accepted_quantity, b.accepted_quantity, "offered quantity")?;
    s.filled_quantity = add(s.filled_quantity, b.filled_quantity, "filled quantity")?;
    Ok(s)
}

/// The participant metrics of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnlReport {
    /// The window `[t_s, t_e]`.
    pub window: (SimTime, SimTime),
    /// Per account, by account id.
    pub accounts: Vec<AccountResult>,
}

#[derive(Default)]
struct OrderAcc {
    accepted: u64,
    open: u64,
    increase: u64,
    decrease: u64,
    replaces: u64,
    filled: u64,
    liquidation: bool,
    end: Option<OrderEnd>,
    // Open at the end of a step: it rested on the book (DES-METRICS 5).
    rested: bool,
}

#[derive(Default)]
struct LaneAcc {
    fills: Vec<LaneFill>,
    transfers: Vec<LaneTransfer>,
    funding: Vec<LaneFunding>,
    // The lane held a position at its instrument's expiry, and the cash
    // the journal booked for it.
    settled: bool,
    settle_cash: i128,
    orders: BTreeMap<u64, OrderAcc>,
    rejected: u64,
    // Liquidation fills by index, and the number of the instrument's marks
    // before each fill and transfer in tape order.
    liquidation_fills: Vec<usize>,
    marks_before_fill: Vec<usize>,
    marks_before_transfer: Vec<usize>,
    // The ledger side, in quanta and lots.
    cash: i128,
    lots: i64,
    basis: i128,
    base_lots: i128,
    opening_lots: i128,
}

struct Ctx {
    specs: BTreeMap<InstrumentId, ValidatedSpec>,
    marks: BTreeMap<InstrumentId, Vec<LaneMark>>,
    index_seen: bool,
    lanes: BTreeMap<(AccountId, InstrumentId), LaneAcc>,
    flows: BTreeMap<AccountId, Vec<AccountFlow>>,
    fees: BTreeMap<ExecId, i128>,
    fill_of_exec: BTreeMap<ExecId, (AccountId, InstrumentId, usize)>,
    order_owner: BTreeMap<u64, (Option<AccountId>, bool)>,
    order_lane: BTreeMap<u64, (AccountId, InstrumentId)>,
    settle_marks: BTreeMap<InstrumentId, (u64, Decimal)>,
    /// Per funding instant, the records' flows in record order: the
    /// account, the instrument and the exact amount; each record also adds
    /// `(None, instrument, None)`.
    funding_instrument: BTreeMap<SimTime, Vec<FundingFlow>>,
    pending_funding: Vec<(SimTime, AccountId, SimTime, i128)>,
    dp: Option<u32>,
    // The orders accepted or replaced in this step.
    step_orders: Vec<u64>,
}

fn inexact(what: &'static str) -> MetricsError {
    MetricsError::Inexact { what }
}

/// `m / 10^scale`, or an error when it does not fit a `Decimal`: the
/// trailing zeros past 28 decimals are dropped, any other digit is an error.
fn exact(mut m: i128, mut scale: u32, what: &'static str) -> Result<Decimal, MetricsError> {
    while scale > 28 {
        if m % 10 != 0 {
            return Err(inexact(what));
        }
        m /= 10;
        scale -= 1;
    }
    Decimal::try_from_i128_with_scale(m, scale).map_err(|_| inexact(what))
}

/// `a * b`, or an error when the product would round or overflow
/// (DES-METRICS 2): computed on the mantissas, since `rust_decimal` rounds
/// silently past 28 decimals.
pub(crate) fn mul(a: Decimal, b: Decimal, what: &'static str) -> Result<Decimal, MetricsError> {
    let (a, b) = (a.normalize(), b.normalize());
    let m = a
        .mantissa()
        .checked_mul(b.mantissa())
        .ok_or_else(|| inexact(what))?;
    exact(m, a.scale() + b.scale(), what)
}

/// `a + b`, or an error when the sum would round or overflow.
pub(crate) fn add(a: Decimal, b: Decimal, what: &'static str) -> Result<Decimal, MetricsError> {
    let scale = a.scale().max(b.scale());
    let up = |d: Decimal| {
        10i128
            .checked_pow(scale - d.scale())
            .and_then(|f| d.mantissa().checked_mul(f))
            .ok_or_else(|| inexact(what))
    };
    let m = up(a)?.checked_add(up(b)?).ok_or_else(|| inexact(what))?;
    exact(m, scale, what)
}

/// `a - b`, exactly.
pub(crate) fn sub(a: Decimal, b: Decimal, what: &'static str) -> Result<Decimal, MetricsError> {
    add(a, -b, what)
}

/// `a + b` on quanta or lots, or an error on overflow.
fn iadd<T: num_like::Checked>(a: &mut T, b: T, what: &'static str) -> Result<(), MetricsError> {
    *a = a.checked(b).ok_or_else(|| inexact(what))?;
    Ok(())
}

mod num_like {
    pub trait Checked: Sized + Copy {
        fn checked(self, b: Self) -> Option<Self>;
    }
    impl Checked for i128 {
        fn checked(self, b: Self) -> Option<Self> {
            self.checked_add(b)
        }
    }
    impl Checked for i64 {
        fn checked(self, b: Self) -> Option<Self> {
            self.checked_add(b)
        }
    }
    impl Checked for u64 {
        fn checked(self, b: Self) -> Option<Self> {
            self.checked_add(b)
        }
    }
}

/// One flow of a funding record: the account (none for the record's own
/// line), the instrument and the exact amount.
type FundingFlow = (Option<AccountId>, InstrumentId, Option<Exact>);

fn ns(t: SimTime) -> u64 {
    t.0
}

impl Ctx {
    fn cash(&self, quanta: i128) -> Result<Decimal, MetricsError> {
        let dp = self.dp.ok_or(MetricsError::NoCashQuantum)?;
        Decimal::try_from_i128_with_scale(quanta, dp).map_err(|_| inexact("cash"))
    }

    fn spec(&self, id: InstrumentId) -> Result<&ValidatedSpec, MetricsError> {
        self.specs
            .get(&id)
            .ok_or(MetricsError::UnknownInstrument(id))
    }

    fn is_spot(&self, id: InstrumentId) -> bool {
        self.specs
            .get(&id)
            .is_some_and(|s| s.spec().kind == InstrumentKind::Spot)
    }

    fn mark(&mut self, id: InstrumentId, t: SimTime, price: Decimal) {
        self.marks
            .entry(id)
            .or_default()
            .push(LaneMark { time: ns(t), price });
    }

    fn lane(&mut self, account: AccountId, id: InstrumentId) -> &mut LaneAcc {
        self.lanes.entry((account, id)).or_default()
    }

    fn output(&mut self, step: &Step<'_>, o: &VenueOutput) -> Result<(), MetricsError> {
        let t = step.t;
        match o {
            VenueOutput::Listed(spec, _, _) => {
                let dp = spec.cash_quantum().dp();
                if self.dp.is_some_and(|d| d != dp) {
                    return Err(MetricsError::MixedCashQuantum);
                }
                self.dp = Some(dp);
                self.specs.insert(spec.spec().id, spec.clone());
            }
            VenueOutput::Index(e) => {
                self.index_seen = true;
                let spots: Vec<InstrumentId> = self
                    .specs
                    .iter()
                    .filter(|(_, s)| s.spec().kind == InstrumentKind::Spot)
                    .map(|(id, _)| *id)
                    .collect();
                for id in spots {
                    self.mark(id, t, e.value);
                }
            }
            VenueOutput::Mark(m) => {
                if !self.is_spot(m.instrument) || !self.index_seen {
                    self.mark(m.instrument, t, m.value);
                }
            }
            VenueOutput::Funding(f) => {
                // Each account's funding lane at this instant, from the
                // record's flows: the journal entry names the instant only.
                let e = self.funding_instrument.entry(f.t).or_default();
                if let LedgerInput::CcpFlows { flows, .. } = &f.input {
                    e.extend(flows.iter().map(|c| {
                        (
                            Some(c.account),
                            c.instrument.unwrap_or(f.instrument),
                            Some(c.amount),
                        )
                    }));
                }
                e.push((None, f.instrument, None));
            }
            VenueOutput::Expiry(rec) => {
                for s in &rec.settlements {
                    self.settle(s.instrument, s.t, s.price)?;
                }
            }
            VenueOutput::Core(c) => self.core(step, c)?,
            _ => {}
        }
        Ok(())
    }

    fn settle(&mut self, id: InstrumentId, t: SimTime, price: Decimal) -> Result<(), MetricsError> {
        let spec = self.spec(id)?.spec().clone();
        let value = match spec.kind {
            InstrumentKind::Option { strike, right } => {
                let k = Decimal::from(strike);
                match right {
                    OptionRight::Call => sub(price, k, "payoff")?.max(Decimal::ZERO),
                    OptionRight::Put => sub(k, price, "payoff")?.max(Decimal::ZERO),
                }
            }
            _ => price,
        };
        // Every lane of the instrument takes the settlement price as its
        // last reference price, so both sides of a fill see the same `m_H`.
        self.settle_marks.insert(id, (ns(t), value));
        for (_, lane) in self.lanes.iter_mut().filter(|((_, i), _)| *i == id) {
            if lane.lots != 0 {
                lane.settled = true;
            }
        }
        Ok(())
    }

    fn core(&mut self, step: &Step<'_>, c: &CoreOutput) -> Result<(), MetricsError> {
        let t = step.t;
        match c {
            CoreOutput::Accepted {
                order,
                owner,
                instrument,
                ..
            } => {
                let liquidation = matches!(owner, Owner::Liquidation);
                let new = match step.input {
                    VenueInput::Order(CoreInput::Order(OrderCommand::New(n)))
                        if n.instrument == *instrument =>
                    {
                        Some((n.account, n.qty.get()))
                    }
                    _ => None,
                };
                self.order_owner
                    .insert(order.0, (new.map(|n| n.0), liquidation));
                if let (Some((account, qty)), false) = (new, liquidation) {
                    self.step_orders.push(order.0);
                    self.order_lane.insert(order.0, (account, *instrument));
                    self.lane(account, *instrument).orders.insert(
                        order.0,
                        OrderAcc {
                            accepted: qty,
                            open: qty,
                            ..OrderAcc::default()
                        },
                    );
                }
            }
            CoreOutput::Rejected { .. } => {
                if let VenueInput::Order(CoreInput::Order(OrderCommand::New(n))) = step.input {
                    iadd(
                        &mut self.lane(n.account, n.instrument).rejected,
                        1,
                        "rejected",
                    )?;
                }
            }
            CoreOutput::Replaced { order, qty, .. } => {
                if let Some(acc) = self.order_mut(order.0) {
                    let q = qty.get();
                    iadd(&mut acc.increase, q.saturating_sub(acc.open), "increase")?;
                    iadd(&mut acc.decrease, acc.open.saturating_sub(q), "decrease")?;
                    iadd(&mut acc.replaces, 1, "replaces")?;
                    acc.open = q;
                    self.step_orders.push(order.0);
                }
            }
            CoreOutput::Done { order, terminal } => {
                if let Some(acc) = self.order_mut(order.0) {
                    acc.end = Some(match terminal {
                        Terminal::Filled => OrderEnd::Filled,
                        Terminal::Cancelled(_) => OrderEnd::Cancelled,
                    });
                }
            }
            CoreOutput::Fill(f) => {
                let spec = self.spec(f.instrument)?.clone();
                let s = spec.spec();
                let price = mul(Decimal::from(f.price.0), s.tick, "fill price")?;
                let qty = mul(Decimal::from(f.qty.get()), s.lot, "fill quantity")?;
                let liquidation = self.order_owner.get(&f.order.0).is_some_and(|(_, l)| *l);
                let marks_before = self.marks.get(&f.instrument).map_or(0, Vec::len);
                // A liquidation order has no `New` input: it is recorded at
                // its first fill, for its open quantity then, and counted
                // apart (DES-METRICS 5).
                if liquidation && !self.order_lane.contains_key(&f.order.0) {
                    let open = f
                        .qty
                        .get()
                        .checked_add(f.leaves.get())
                        .ok_or_else(|| inexact("order"))?;
                    self.order_lane.insert(f.order.0, (f.account, f.instrument));
                    self.lane(f.account, f.instrument).orders.insert(
                        f.order.0,
                        OrderAcc {
                            accepted: open,
                            open,
                            liquidation: true,
                            ..OrderAcc::default()
                        },
                    );
                }
                let recorded = self
                    .lanes
                    .get(&(f.account, f.instrument))
                    .is_some_and(|l| l.orders.contains_key(&f.order.0));
                let lane = self.lanes.entry((f.account, f.instrument)).or_default();
                if let Some(acc) = lane.orders.get_mut(&f.order.0) {
                    acc.open = f.leaves.get();
                    iadd(&mut acc.filled, f.qty.get(), "filled")?;
                }
                if liquidation {
                    lane.liquidation_fills.push(lane.fills.len());
                }
                lane.marks_before_fill.push(marks_before);
                // The ledger side: the position and basis of ECON 10.3.
                if !matches!(s.kind, InstrumentKind::Spot) {
                    apply_to_position(lane, f.side, f.price, f.qty.get(), &spec)?;
                }
                let index = lane.fills.len();
                lane.fills.push(LaneFill {
                    time: ns(t),
                    side: if f.side == Side::Buy {
                        Action::Buy
                    } else {
                        Action::Sell
                    },
                    price,
                    quantity: qty,
                    quote_fee: Decimal::ZERO,
                    base_fee: Decimal::ZERO,
                    liquidity: match f.liquidity {
                        Liquidity::Maker => MmLiquidity::Maker,
                        Liquidity::Taker => MmLiquidity::Taker,
                    },
                    excluded_from_quality: liquidation,
                    order_id: recorded.then_some(f.order.0),
                });
                self.fill_of_exec
                    .insert(f.exec, (f.account, f.instrument, index));
            }
            CoreOutput::AdlClose(a) => {
                let spec = self.spec(a.instrument)?.clone();
                let s = spec.spec();
                let qty = mul(Decimal::from(a.lots.get()), s.lot, "adl quantity")?;
                let cash = self.cash(a.cash)?;
                let marks_before = self.marks.get(&a.instrument).map_or(0, Vec::len);
                let lane = self.lane(a.account, a.instrument);
                lane.marks_before_transfer.push(marks_before);
                let side = if lane.lots > 0 {
                    Action::Sell
                } else {
                    Action::Buy
                };
                release(lane, a.lots.get())?;
                lane.transfers.push(LaneTransfer {
                    time: ns(t),
                    side,
                    quantity: qty,
                    cash,
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn order_mut(&mut self, order: u64) -> Option<&mut OrderAcc> {
        let key = self.order_lane.get(&order)?;
        self.lanes.get_mut(key)?.orders.get_mut(&order)
    }

    fn posting(&mut self, j: &JournalEntry) -> Result<(), MetricsError> {
        for (party, sign) in [(j.credit, 1i128), (j.debit, -1i128)] {
            let LedgerAccount::Participant(account) = party else {
                continue;
            };
            let r = j
                .amount
                .checked_mul(sign)
                .ok_or_else(|| inexact("posting"))?;
            match (j.refs, j.asset) {
                (Refs::Endowment, Asset::Base) => {
                    let spot = self
                        .specs
                        .iter()
                        .find(|(_, s)| s.spec().kind == InstrumentKind::Spot)
                        .map(|(id, _)| *id)
                        .ok_or(MetricsError::NoSpot)?;
                    let lane = self.lane(account, spot);
                    iadd(&mut lane.opening_lots, r, "endowment")?;
                    iadd(&mut lane.base_lots, r, "endowment")?;
                }
                (Refs::Endowment, Asset::Quote) => {}
                (
                    Refs::Fill {
                        exec, instrument, ..
                    },
                    asset,
                ) => {
                    let lane = self.lane(account, instrument);
                    match asset {
                        Asset::Base => iadd(&mut lane.base_lots, r, "base")?,
                        Asset::Quote => iadd(&mut lane.cash, r, "cash")?,
                    }
                    if matches!(j.cause, Cause::Fee | Cause::Rebate) {
                        iadd(self.fees.entry(exec).or_default(), -r, "fee")?;
                    }
                }
                (Refs::Settlement { instrument, .. }, _) => {
                    let lane = self.lane(account, instrument);
                    iadd(&mut lane.cash, r, "cash")?;
                    iadd(&mut lane.settle_cash, r, "settlement cash")?;
                }
                (Refs::Adl { instrument, .. }, _) => {
                    iadd(&mut self.lane(account, instrument).cash, r, "cash")?;
                }
                (Refs::FundingInstant(ft), _) => {
                    self.pending_funding.push((ft, account, j.t, r));
                }
                (Refs::Account(_), _) => {
                    let kind = match j.cause {
                        Cause::Adl => FlowKind::AutoDeleveragingTopUp,
                        Cause::InsuranceDraw => FlowKind::InsuranceFundDraw,
                        _ => FlowKind::Other,
                    };
                    let amount = self.cash(r)?;
                    self.flows.entry(account).or_default().push(AccountFlow {
                        time: ns(j.t),
                        kind,
                        amount,
                    });
                }
            }
        }
        Ok(())
    }

    fn end_step(&mut self) -> Result<(), MetricsError> {
        // An order accepted or replaced in this step and still open at its
        // end rested on the book.
        for id in std::mem::take(&mut self.step_orders) {
            if let Some(acc) = self.order_mut(id)
                && acc.end.is_none()
            {
                acc.rested = true;
            }
        }
        // Each journal entry of an account at a funding instant is matched
        // to the account's flows of that instant in record order, each flow
        // rounded to the cash quantum as the ledger books it; a flow that
        // rounds to zero has no entry (DES-METRICS 3.2, "Funding").
        let mut used: BTreeMap<(SimTime, AccountId), usize> = BTreeMap::new();
        for (ft, account, t, r) in std::mem::take(&mut self.pending_funding) {
            let dp = self.dp.ok_or(MetricsError::NoCashQuantum)?;
            let all = self
                .funding_instrument
                .get(&ft)
                .ok_or(MetricsError::FundingWithoutRecord(ft))?;
            let mut own = Vec::new();
            for (who, id, amount) in all {
                if *who != Some(account) {
                    continue;
                }
                let Some(amount) = amount else { continue };
                let q = amount
                    .round_to_units(dp, Rounding::HalfEven, "funding")
                    .map_err(|_| inexact("funding"))?;
                if q != 0 {
                    own.push((*id, q));
                }
            }
            let id = if own.is_empty() {
                let mut ids: Vec<InstrumentId> = all
                    .iter()
                    .filter(|(a, _, _)| a.is_none())
                    .map(|(_, i, _)| *i)
                    .collect();
                ids.sort();
                ids.dedup();
                let [id] = ids[..] else {
                    return Err(MetricsError::AmbiguousFunding(ft, account));
                };
                id
            } else {
                let k = used.entry((ft, account)).or_default();
                let Some(&(id, q)) = own.get(*k) else {
                    return Err(MetricsError::AmbiguousFunding(ft, account));
                };
                if q != r {
                    return Err(MetricsError::AmbiguousFunding(ft, account));
                }
                *k += 1;
                id
            };
            let amount = self.cash(r)?;
            let lane = self.lane(account, id);
            iadd(&mut lane.cash, r, "cash")?;
            lane.funding.push(LaneFunding {
                time: ns(t),
                amount,
            });
        }
        Ok(())
    }
}

/// `apply_to_position` of the ledger (ECON 10.3) on the rebuilt position.
fn apply_to_position(
    lane: &mut LaneAcc,
    side: Side,
    price: Ticks,
    n: u64,
    spec: &ValidatedSpec,
) -> Result<(), MetricsError> {
    let dir: i64 = if side == Side::Buy { 1 } else { -1 };
    let lots = |l: u64| {
        i64::try_from(l)
            .ok()
            .and_then(|l| l.checked_mul(dir))
            .ok_or_else(|| inexact("lots"))
    };
    // Signed cash of `l` lots of this fill: a buy pays.
    let signed = |l: u64| -> Result<i128, MetricsError> {
        let c = spec
            .cash(price, Lots(l))
            .map_err(|_| inexact("fill cash"))?
            .get();
        Ok(if dir > 0 { -c } else { c })
    };
    let q_abs = lane.lots.unsigned_abs();
    let reducing = lane.lots != 0 && (lane.lots > 0) != (dir > 0);
    if !reducing {
        iadd(&mut lane.basis, -signed(n)?, "basis")?;
        iadd(&mut lane.lots, lots(n)?, "lots")?;
        return Ok(());
    }
    let close = n.min(q_abs);
    let r = released(lane.basis, close, q_abs)?;
    iadd(&mut lane.basis, -r, "basis")?;
    iadd(&mut lane.lots, lots(close)?, "lots")?;
    let rest = n.saturating_sub(close);
    if rest > 0 {
        iadd(&mut lane.basis, -signed(rest)?, "basis")?;
        iadd(&mut lane.lots, lots(rest)?, "lots")?;
    }
    Ok(())
}

/// The basis released by closing `close` of `q_abs` lots, rounded half to
/// even as the ledger does.
fn released(basis: i128, close: u64, q_abs: u64) -> Result<i128, MetricsError> {
    if close == q_abs {
        return Ok(basis);
    }
    let num = basis
        .checked_mul(i128::from(close))
        .ok_or_else(|| inexact("released"))?;
    let den = i128::from(q_abs);
    let (q, r) = (num.div_euclid(den), num.rem_euclid(den));
    let up = |q: i128| q.checked_add(1).ok_or_else(|| inexact("released"));
    // `r < den`, so `r` against `den - r` compares `2r` with `den`.
    Ok(match r.cmp(&(den - r)) {
        std::cmp::Ordering::Less => q,
        std::cmp::Ordering::Greater => up(q)?,
        std::cmp::Ordering::Equal if q & 1 == 0 => q,
        std::cmp::Ordering::Equal => up(q)?,
    })
}

/// An `Adl` close of `lots`: the position moves toward zero and releases
/// its basis by the same proportional rule.
fn release(lane: &mut LaneAcc, lots: u64) -> Result<(), MetricsError> {
    let q_abs = lane.lots.unsigned_abs();
    let close = lots.min(q_abs);
    let r = released(lane.basis, close, q_abs)?;
    iadd(&mut lane.basis, -r, "basis")?;
    let close = i64::try_from(close).map_err(|_| inexact("lots"))?;
    let step = -(lane.lots.signum() * close);
    iadd(&mut lane.lots, step, "lots")?;
    Ok(())
}

/// The participant metrics of the run in `steps`, whose window is its first
/// and last input.
///
/// # Errors
///
/// [`MetricsError`] for a run the adapter cannot read (an unknown
/// instrument, a fill with no reference price) and for a refusal of
/// market-maker-rs.
pub fn pnl<'a>(
    steps: impl IntoIterator<Item = Step<'a>>,
    params: &PnlParams,
) -> Result<PnlReport, MetricsError> {
    let mut ctx = Ctx {
        specs: BTreeMap::new(),
        marks: BTreeMap::new(),
        index_seen: false,
        lanes: BTreeMap::new(),
        flows: BTreeMap::new(),
        fees: BTreeMap::new(),
        fill_of_exec: BTreeMap::new(),
        order_owner: BTreeMap::new(),
        funding_instrument: BTreeMap::new(),
        pending_funding: Vec::new(),
        order_lane: BTreeMap::new(),
        settle_marks: BTreeMap::new(),
        dp: None,
        step_orders: Vec::new(),
    };
    let mut window: Option<(SimTime, SimTime)> = None;
    for step in steps {
        window = Some(window.map_or((step.t, step.t), |(s, _)| (s, step.t)));
        if let VenueInput::Step(VenueStep::Listing(list)) = step.input {
            for (spec, _) in list {
                // One cash quantum for the run: the journal's amounts have
                // no instrument, so two quanta would be ambiguous.
                let dp = spec.cash_quantum().dp();
                if ctx.dp.is_some_and(|d| d != dp) {
                    return Err(MetricsError::MixedCashQuantum);
                }
                ctx.dp = Some(dp);
                ctx.specs.insert(spec.spec().id, spec.clone());
            }
        }
        for o in step.outputs {
            ctx.output(&step, o)?;
        }
        for j in step.journal {
            ctx.posting(j)?;
        }
        ctx.end_step()?;
    }
    let (t_s, t_e) = window.ok_or(MetricsError::EmptyRun)?;
    for (exec, fee) in std::mem::take(&mut ctx.fees) {
        let fee = ctx.cash(fee)?;
        if let Some((a, i, n)) = ctx.fill_of_exec.get(&exec)
            && let Some(lane) = ctx.lanes.get_mut(&(*a, *i))
            && let Some(f) = lane.fills.get_mut(*n)
        {
            f.quote_fee = add(f.quote_fee, fee, "fee")?;
        }
    }
    let end = t_e.0.checked_add(1).ok_or_else(|| inexact("window end"))?;
    let win = Window::new(t_s.0, end, TimeUnit::Nanoseconds).map_err(MetricsError::from)?;
    let accounts: Vec<AccountId> = {
        let mut a: Vec<AccountId> = ctx.lanes.keys().map(|(a, _)| *a).collect();
        a.extend(ctx.flows.keys().copied());
        a.sort();
        a.dedup();
        a
    };
    let mut out = Vec::new();
    for account in accounts {
        out.push(account_result(&ctx, account, win, params)?);
    }
    Ok(PnlReport {
        window: (t_s, t_e),
        accounts: out,
    })
}

struct Built {
    instrument: InstrumentId,
    delay: u64,
    role: LaneRole,
    kind: LaneKind,
    multiplier: Decimal,
    opening: Option<Opening>,
    marks: Vec<LaneMark>,
    settlement: Option<Settlement>,
    orders: Vec<OrderRecord>,
    ledger: LedgerTotals,
    reduced_then_filled: u64,
    tape_order: u64,
    liquidation_spread: Decimal,
    seq_marks: Vec<u64>,
    seq_fills: Vec<u64>,
    seq_transfers: Vec<u64>,
}

fn account_result(
    ctx: &Ctx,
    account: AccountId,
    win: Window,
    params: &PnlParams,
) -> Result<AccountResult, MetricsError> {
    let mut built = Vec::new();
    let mut lanes_acc = Vec::new();
    for ((a, id), lane) in ctx.lanes.range((account, InstrumentId(0))..) {
        if *a != account {
            break;
        }
        let spec = ctx.spec(*id)?.spec();
        let kind = match spec.kind {
            InstrumentKind::Option { .. } => LaneKind::Option,
            _ => LaneKind::Linear,
        };
        let m = spec.contract_size;
        let delay = params.intervals.of(spec.kind);
        if let InstrumentKind::Option { .. } = spec.kind
            && let Some(h) = params.horizons.iter().find(|h| **h < delay)
        {
            return Err(MetricsError::HorizonBelowOptionMarkInterval {
                horizon: *h,
                interval: delay,
            });
        }
        let mut marks = ctx.marks.get(id).cloned().unwrap_or_default();
        let mut settle = None;
        if let Some((st, price)) = ctx.settle_marks.get(id).copied() {
            // The settlement price may be `m_H` (section 4), on every lane
            // of the instrument.
            marks.retain(|mk| mk.time <= st);
            marks.push(LaneMark { time: st, price });
        }
        if let (true, Some((st, price))) = (lane.settled, ctx.settle_marks.get(id).copied()) {
            let mut c = ctx.cash(lane.settle_cash)?;
            if kind == LaneKind::Linear {
                // The journal pays the value less the basis; the
                // attribution takes the fills' full cash, so it is given
                // the value: the journal amount plus the basis before.
                c = add(
                    c,
                    ctx.cash(basis_before_settlement(ctx, account, *id)?)?,
                    "settlement cash",
                )?;
            }
            settle = Some(Settlement {
                time: st,
                price,
                cash: c,
            });
        }
        let opening = if lane.opening_lots != 0 {
            let price = marks
                .first()
                .map(|mk| mk.price)
                .ok_or(MetricsError::NoOpeningPrice(*id))?;
            Some(Opening {
                position: mul(Decimal::from(lane.opening_lots), spec.lot, "opening")?,
                price,
            })
        } else {
            None
        };
        // An order reduced by a replace and then filled ends `Filled` for
        // its fillable quantity; market-maker-rs takes the decrease, and
        // `reduced_then_filled` counts those orders.
        let mut reduced_then_filled = 0;
        let orders = lane
            .orders
            .iter()
            .map(|(oid, o)| {
                let lot = spec.lot;
                let end = o.end.unwrap_or(OrderEnd::Open);
                if end == OrderEnd::Filled && o.decrease > 0 {
                    reduced_then_filled += 1;
                }
                Ok(
                    OrderRecord::new(*oid, mul(Decimal::from(o.accepted), lot, "order")?, end)
                        .with_replaces(
                            o.replaces,
                            mul(Decimal::from(o.increase), lot, "order")?,
                            mul(Decimal::from(o.decrease), lot, "order")?,
                        )
                        .with_liquidation(o.liquidation),
                )
            })
            .collect::<Result<Vec<_>, MetricsError>>()?;
        // Fills and transfers that share their instant with a mark that
        // follows them on the tape; the lane sequence applies them in tape
        // order, and `tape_order` counts them.
        let all_marks = ctx.marks.get(id).map_or(&[][..], Vec::as_slice);
        // The settlement mark is added after every record of its instant.
        let settle_at = ctx.settle_marks.get(id).map(|(st, _)| *st);
        let later_mark_at = |before: usize, time: u64| {
            settle_at == Some(time)
                || all_marks
                    .get(before..)
                    .is_some_and(|rest| rest.iter().any(|mk| mk.time == time))
        };
        let tape_order = lane
            .fills
            .iter()
            .zip(&lane.marks_before_fill)
            .filter(|(f, b)| later_mark_at(**b, f.time))
            .count()
            + lane
                .transfers
                .iter()
                .zip(&lane.marks_before_transfer)
                .filter(|(x, b)| later_mark_at(**b, x.time))
                .count();
        // The tape order of the marks, fills and transfers: mark `i` is
        // `2i + 1`, a record after `b` marks is `2b`, so it falls between
        // the marks around it; the settlement mark comes last.
        let seq_marks: Vec<u64> = marks
            .iter()
            .enumerate()
            .map(|(i, mk)| {
                if i >= all_marks.len() || settle_at == Some(mk.time) && i + 1 == marks.len() {
                    u64::MAX
                } else {
                    2 * i as u64 + 1
                }
            })
            .collect();
        let seq_fills: Vec<u64> = lane
            .marks_before_fill
            .iter()
            .map(|b| 2 * *b as u64)
            .collect();
        let seq_transfers: Vec<u64> = lane
            .marks_before_transfer
            .iter()
            .map(|b| 2 * *b as u64)
            .collect();
        // `liquidation_spread` by the rule of `spread_capture`: the last
        // mark before the fill in tape order.
        let mut liquidation_spread = Decimal::ZERO;
        for i in &lane.liquidation_fills {
            let f = &lane.fills[*i];
            let at = seq_fills[*i];
            let m_f = marks
                .iter()
                .zip(&seq_marks)
                .take_while(|(mk, _)| mk.time <= f.time)
                .filter(|(mk, q)| mk.time < f.time || **q <= at)
                .last()
                .map(|(mk, _)| mk)
                .map(|mk| mk.price)
                .or(opening.map(|o| o.price))
                .ok_or(MetricsError::NoOpeningPrice(*id))?;
            let signed = if f.side == Action::Buy {
                f.quantity
            } else {
                -f.quantity
            };
            let edge = mul(
                mul(signed, m, "liquidation spread")?,
                sub(m_f, f.price, "liquidation spread")?,
                "liquidation spread",
            )?;
            liquidation_spread = add(liquidation_spread, edge, "liquidation spread")?;
        }
        let ledger = ledger_side(ctx, lane, spec, &marks, settle.is_some())?;
        built.push(Built {
            instrument: *id,
            delay,
            role: params
                .roles
                .get(&(account, *id))
                .copied()
                .unwrap_or(LaneRole::Quoted),
            kind,
            multiplier: m,
            opening,
            marks,
            settlement: settle,
            orders,
            ledger,
            reduced_then_filled,
            tape_order: tape_order as u64,
            liquidation_spread,
            seq_marks,
            seq_fills,
            seq_transfers,
        });
        lanes_acc.push(lane);
    }
    let flows: &[AccountFlow] = ctx.flows.get(&account).map_or(&[], Vec::as_slice);
    let records: Vec<LaneRecords<'_>> = built
        .iter()
        .zip(&lanes_acc)
        .map(|(b, l)| {
            let mut r = LaneRecords::new(b.role, b.kind, b.multiplier)
                .with_marks(&b.marks)
                .with_fills(&l.fills)
                .with_transfers(&l.transfers)
                .with_funding(&l.funding)
                .with_orders(&b.orders)
                .with_sequence(LaneSequence::new(
                    &b.seq_marks,
                    &b.seq_fills,
                    &b.seq_transfers,
                ));
            if let Some(o) = b.opening {
                r = r.with_opening(o);
            }
            if let Some(s) = b.settlement {
                r = r.with_settlement(s);
            }
            r
        })
        .collect();
    let input = AccountInput::new(win, records, flows)?;
    let attribution = attribute_account(&input)?;
    let account_transfers = attribution.external_flows;
    let mut ledger_net = account_transfers;
    for b in &built {
        ledger_net = add(ledger_net, b.ledger.net_pnl, "ledger net")?;
    }
    let books = AccountBooks {
        lanes: built.iter().map(|b| b.ledger).collect(),
        net_pnl: ledger_net,
    };
    let residuals = attribution.residuals(&books)?;
    let mut lanes = Vec::new();
    let mut account_sums = vec![([QualitySums::default(); 5], 0_u64); params.horizons.len()];
    let mut by_resting = [OrderStats::default(); 2];
    for (index, (b, l)) in built.iter().zip(&lanes_acc).enumerate() {
        let mut quality = Vec::new();
        for (h, acc) in params.horizons.iter().zip(&mut account_sums) {
            let q = lane_fill_quality(
                &input,
                index,
                LaneQualitySpec {
                    horizon: *h,
                    max_mark_delay: b.delay,
                },
            )?;
            // The account figures come from the lanes' sums (DES-METRICS
            // 2, "Breakdown"); the sums are checked to give market-maker-rs's
            // lane figures.
            let (sums, flagged) = lane_sums(
                &l.fills,
                &b.marks,
                b.opening.map(|o| o.price),
                b.multiplier,
                *h,
                b.delay,
            )?;
            let mm = [&q.all, &q.buys, &q.sells, &q.maker, &q.taker];
            for (s, m) in sums.iter().zip(mm) {
                if s.finish()? != side_of(m) {
                    return Err(inexact("lane fill quality sums"));
                }
            }
            for (a, s) in acc.0.iter_mut().zip(&sums) {
                *a = a.plus(s)?;
            }
            iadd(&mut acc.1, flagged, "flagged")?;
            quality.push(q);
        }
        let rested = |id: u64| l.orders.get(&id).is_some_and(|o| o.rested);
        let split = [
            order_stats(&b.orders, &l.fills, b.multiplier, rested)?,
            order_stats(&b.orders, &l.fills, b.multiplier, |id| !rested(id))?,
        ];
        for (a, s) in by_resting.iter_mut().zip(&split) {
            *a = plus_stats(a, s)?;
        }
        let o = &attribution.lanes[index];
        let whole = plus_stats(&split[0], &split[1])?;
        if whole != o.orders {
            return Err(MetricsError::RestingSplit(b.instrument));
        }
        lanes.push(LaneResult {
            instrument: b.instrument,
            role: b.role,
            attribution: o.attribution,
            liquidation_spread: b.liquidation_spread,
            reduced_then_filled: b.reduced_then_filled,
            tape_order: b.tape_order,
            ledger: (b.ledger.net_pnl, b.ledger.position),
            fills: o.fills,
            volume: o.volume,
            orders: o.orders,
            rejected: l.rejected,
            quality,
            orders_by_resting: split,
        });
    }
    let quality = params
        .horizons
        .iter()
        .zip(&account_sums)
        .map(|(h, (sums, flagged))| {
            let mut sides = [crate::results::Side::default(); 5];
            for (side, s) in sides.iter_mut().zip(sums) {
                *side = s.finish()?;
            }
            Ok(GroupQuality {
                horizon: *h,
                sides,
                flagged: *flagged,
            })
        })
        .collect::<Result<Vec<_>, MetricsError>>()?;
    let equity_rounding = equity_rounding(ctx, account, &built)?;
    Ok(AccountResult {
        account,
        lanes,
        attribution,
        account_transfers,
        ledger_net,
        residuals,
        quality,
        orders_by_resting: by_resting,
        equity_rounding,
    })
}

/// The basis of a future lane just before its settlement: the rebuilt
/// basis, since nothing but the settlement follows it.
/// The rounding of the ledger's own equity (DES-METRICS 3.5): per open
/// derivative lane, `X * M * m_end` less the basis for a future or perp
/// (its `upnl`) and `X * M * m_end` for an option, rounded half to even to
/// the cash quantum; and the XYZ balance at the index. Settled lanes hold
/// nothing.
fn equity_rounding(
    ctx: &Ctx,
    account: AccountId,
    built: &[Built],
) -> Result<EquityRounding, MetricsError> {
    let mut out = EquityRounding::default();
    let Some(dp) = ctx.dp else {
        return Ok(out);
    };
    let half = Decimal::new(5, dp + 1);
    for b in built {
        let lane = ctx
            .lanes
            .get(&(account, b.instrument))
            .ok_or(MetricsError::UnknownInstrument(b.instrument))?;
        let spec = ctx.spec(b.instrument)?.spec();
        let open = match spec.kind {
            InstrumentKind::Spot => lane.base_lots != 0,
            _ => lane.lots != 0 && b.settlement.is_none(),
        };
        if !open {
            continue;
        }
        let m_end = b
            .marks
            .last()
            .map(|m| m.price)
            .ok_or(MetricsError::NoClosingPrice(b.instrument))?;
        let exact = match spec.kind {
            InstrumentKind::Spot if lane.base_lots != 0 => {
                let x = mul(Decimal::from(lane.base_lots), spec.lot, "spot position")?;
                mul(x, m_end, "spot value")?
            }
            InstrumentKind::Spot => continue,
            _ if lane.lots == 0 || b.settlement.is_some() => continue,
            kind => {
                let x = mul(Decimal::from(lane.lots), spec.lot, "position")?;
                let value = mul(mul(x, spec.contract_size, "value")?, m_end, "value")?;
                if matches!(kind, InstrumentKind::Option { .. }) {
                    value
                } else {
                    sub(value, ctx.cash(lane.basis)?, "upnl")?
                }
            }
        };
        if spec.kind != InstrumentKind::Spot {
            iadd(&mut out.open_lanes, 1, "open lanes")?;
        }
        let rounded =
            exact.round_dp_with_strategy(dp, rust_decimal::RoundingStrategy::MidpointNearestEven);
        out.rounding = add(
            out.rounding,
            sub(rounded, exact, "equity rounding")?,
            "equity rounding",
        )?;
        out.bound = add(out.bound, half, "equity bound")?;
    }
    Ok(out)
}

fn basis_before_settlement(
    ctx: &Ctx,
    account: AccountId,
    id: InstrumentId,
) -> Result<i128, MetricsError> {
    ctx.lanes
        .get(&(account, id))
        .map(|l| l.basis)
        .ok_or(MetricsError::UnknownInstrument(id))
}

/// The ledger side of a lane (section 3.5).
fn ledger_side(
    ctx: &Ctx,
    lane: &LaneAcc,
    spec: &xynthex_types::InstrumentSpec,
    marks: &[LaneMark],
    settled: bool,
) -> Result<LedgerTotals, MetricsError> {
    let cash = ctx.cash(lane.cash)?;
    let m_end = marks.last().map_or(Decimal::ZERO, |m| m.price);
    let m_start = marks.first().map_or(Decimal::ZERO, |m| m.price);
    let (net, position) = match spec.kind {
        InstrumentKind::Spot => {
            let x_end = mul(Decimal::from(lane.base_lots), spec.lot, "spot position")?;
            let x_start = mul(Decimal::from(lane.opening_lots), spec.lot, "spot position")?;
            let v_end = mul(x_end, m_end, "spot value")?;
            let v_start = mul(x_start, m_start, "spot value")?;
            (
                add(cash, sub(v_end, v_start, "spot net")?, "spot net")?,
                x_end,
            )
        }
        _ if settled => (cash, Decimal::ZERO),
        kind => {
            let x = mul(Decimal::from(lane.lots), spec.lot, "position")?;
            let value = mul(mul(x, spec.contract_size, "value")?, m_end, "value")?;
            let basis = if matches!(kind, InstrumentKind::Option { .. }) {
                Decimal::ZERO
            } else {
                ctx.cash(lane.basis)?
            };
            (add(cash, sub(value, basis, "net")?, "net")?, x)
        }
    };
    Ok(LedgerTotals {
        net_pnl: net,
        position,
    })
}

#[cfg(test)]
mod tests {
    use super::released;

    #[test]
    fn a_partial_release_rounds_half_to_even() {
        assert_eq!(released(10, 1, 4).unwrap(), 2); // 2.5 -> 2
        assert_eq!(released(14, 1, 4).unwrap(), 4); // 3.5 -> 4
        assert_eq!(released(-10, 1, 4).unwrap(), -2);
        assert_eq!(released(7, 3, 3).unwrap(), 7);
    }
}
