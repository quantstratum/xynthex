//! Liquidation types (sub-step 2.9; ADR 0014 sections 2 to 4; XM3-11a).
//!
//! The venue runs the sub-step ([`crate::venue::Venue`]); this module holds
//! its parameters, its taped records and the pure sizing of the spot sale.
//!
//! XM3-11a covers the trigger, the phase 1 cancels, the reassessment, the
//! spot sale and the margin-rs plan for linear positions; XM3-12 the fund
//! and auto-deleveraging. XM3-11b plans options too, under the core rule
//! (`xynthex-m2/1`), with each instrument's taker fee and the free fund as
//! the loss budget, and deleverages options. A plan that exceeds margin-rs's
//! search budget ends the pass [`Outcome::PlanUnavailable`], never
//! `Fatal`.

use crate::ledger::collateral::CollateralView;
use crate::orders::Side;
use xynthex_types::{
    AccountId, Decimal, ExecId, InstrumentId, InstrumentKind, Lots, SimDuration, SimTime, Ticks,
};

/// Where the plan stops (`liq.target`, ADR 0014 section 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// `cash >= 0` and `collateral >= mm`: the `Default` exit condition.
    Maintenance,
    /// `cash >= 0` and `collateral >= im`.
    Initial,
    /// Every position closed.
    Flat,
    /// `Maintenance` with a cushion (QA N34): `cash >= 0` and `collateral`
    /// at least `mm` plus [`MAINTENANCE_BUFFER`] of it, so the first move of
    /// the marks after a pass does not make the account due again. Only
    /// under the M2 rules.
    MaintenanceBuffer,
}

/// The cushion of [`Target::MaintenanceBuffer`], a share of the maintenance
/// requirement: 10 %. A pass that starts at `mm` closes about a tenth of a
/// linear position (`Initial` would close half, `im` being twice `mm`) and
/// leaves room for a move of 0.5 % of the notional.
pub const MAINTENANCE_BUFFER: Decimal = Decimal::from_parts(10, 0, 0, false, 2);

/// The least slippage allowance of a liquidation order on an option, as a
/// share of the index (QA N33): 0.1 %. An option's mark can be zero, and a
/// share of it then allows no price at all.
pub const OPTION_SLIPPAGE_OF_INDEX: Decimal = Decimal::from_parts(1, 0, 0, false, 3);

/// The least slippage allowance on an option, in ticks.
pub const OPTION_SLIPPAGE_TICKS: u32 = 2;

/// The furthest price a liquidation order of `side` may take from `mark`
/// (ADR 0014 section 3): `max_slippage` of the mark on a future or the
/// perpetual (`index` is `None`); on an option the largest of that, 0.1 % of
/// the `index` and two ticks, and never below one tick. `None` on overflow.
#[must_use]
pub fn slippage_cap(
    side: Side,
    mark: Decimal,
    tick: Decimal,
    index: Option<Decimal>,
    max_slippage: Decimal,
) -> Option<Decimal> {
    let Some(index) = index else {
        return match side {
            Side::Sell => Decimal::ONE.checked_sub(max_slippage),
            Side::Buy => Decimal::ONE.checked_add(max_slippage),
        }
        .and_then(|f| mark.checked_mul(f));
    };
    let allowance = mark
        .checked_mul(max_slippage)?
        .max(index.checked_mul(OPTION_SLIPPAGE_OF_INDEX)?)
        .max(tick.checked_mul(Decimal::from(OPTION_SLIPPAGE_TICKS))?);
    match side {
        Side::Sell => mark.checked_sub(allowance).map(|p| p.max(tick)),
        Side::Buy => mark.checked_add(allowance),
    }
}

/// The order of the plan's positions (`liq.order`, ADR 0014 section 4.1,
/// D12, xynthex#2). The spot sale of step 2 comes first under both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    /// Maintenance requirement, largest first, ties by instrument id
    /// ascending: the order margin-rs gives the plan today. The default, and
    /// the order of every manifest of config schema versions 2 to 10.
    #[default]
    LargestMm,
    /// The cash closing a position at its mark brings to `cash_usdc`,
    /// largest first; ties by `mm` descending, then instrument id. Refused
    /// by [`LiquidationParams::validate`] until a margin-rs release offers
    /// the ordering (coordinator decision (a)).
    CashFirst,
}

impl Order {
    /// The manifest spelling. No manifest reader parses `liq.order` yet:
    /// no config schema version records it, and a version 11 manifest is
    /// refused as an unknown schema version.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LargestMm => "largest-mm",
            Self::CashFirst => "cash-first",
        }
    }

    /// Parses the manifest spelling. No manifest reader calls it yet (see
    /// [`Order::as_str`]).
    ///
    /// # Errors
    ///
    /// `"liq.order"` for an unknown value.
    pub fn parse(s: &str) -> Result<Self, &'static str> {
        match s {
            "largest-mm" => Ok(Self::LargestMm),
            "cash-first" => Ok(Self::CashFirst),
            _ => Err("liq.order"),
        }
    }

    /// Sorts the plan's positions by this order (ADR 0014 section 4.1
    /// table). It states the order exactly; the venue's plan is ordered by
    /// margin-rs, which gives `LargestMm` today.
    pub fn sort(self, positions: &mut [Ranked]) {
        match self {
            Self::LargestMm => {
                positions.sort_by(|a, b| b.mm.cmp(&a.mm).then(a.instrument.cmp(&b.instrument)));
            }
            Self::CashFirst => positions.sort_by(|a, b| {
                b.cash
                    .cmp(&a.cash)
                    .then(b.mm.cmp(&a.mm))
                    .then(a.instrument.cmp(&b.instrument))
            }),
        }
    }
}

/// One position of the plan as [`Order::sort`] ranks it, in quanta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ranked {
    /// The instrument.
    pub instrument: InstrumentId,
    /// Its maintenance requirement in the 2.8 view.
    pub mm: i128,
    /// The cash closing it at its mark brings to `cash_usdc`: a future or
    /// perp its upnl, a long option its value, a short option minus its
    /// value.
    pub cash: i128,
}

/// The `liq.*` parameters. `None` in the venue means no liquidation: the M2
/// meaning of every run before config schema 5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiquidationParams {
    /// The furthest a liquidation order trades from the mark (`I_t` for
    /// spot), in `[0, 1)`. Default 0.05. Also what the XYZ of an account is
    /// valued at in its shortfall, and so in the insurance draw and in
    /// auto-deleveraging: derivatives are valued at their marks there.
    pub max_slippage: Decimal,
    /// The same for an order on an option, a share of the option's mark, in
    /// `[0, 1)`. `None`, the value of every run recorded before the field
    /// existed: [`Self::max_slippage`].
    pub option_max_slippage: Option<Decimal>,
    /// The most opposite-side levels offered to the plan per instrument.
    pub max_levels: u32,
    /// Where the plan stops. Default `Maintenance`.
    pub target: Target,
    /// The order of the plan's positions. Default `LargestMm`.
    pub order: Order,
    /// How long an account with positions may have a shortfall before
    /// auto-deleveraging closes them with the fund paying first (ADR 0014
    /// section 5.1, QA P71), above zero. It also makes the fund be shared by
    /// the shortfalls it does not cover together. `None`, the value of every
    /// run recorded before the field existed: no bound, and each account
    /// against the whole fund in turn.
    pub bankrupt_wait: Option<SimDuration>,
}

/// How long an account with positions has had a shortfall (ADR 0014 section
/// 5.1). Read at each collateral view. The time with no shortfall is not
/// counted, and the time before it is forgotten only once the account has
/// had none for a whole `liq.bankrupt_wait` together: a mark that jumps for
/// an instant does not start the count again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BankruptClock {
    /// The time with a shortfall before the spell that runs.
    below: u64,
    /// When the spell that runs started.
    since: SimTime,
    /// Whether it is one with no shortfall.
    solvent: bool,
}

crate::checkpoint::codec::ck_struct!(BankruptClock {
    below,
    since,
    solvent
});

impl BankruptClock {
    /// The clock after a view at `t` that found a shortfall or not; `None`
    /// when nothing is left to remember.
    pub(crate) fn seen(
        clock: Option<Self>,
        short: bool,
        t: SimTime,
        wait: SimDuration,
    ) -> Option<Self> {
        let Some(c) = clock else {
            return short.then_some(Self {
                below: 0,
                since: t,
                solvent: false,
            });
        };
        let spell = t.0.saturating_sub(c.since.0);
        match (c.solvent, short) {
            (false, true) => Some(c),
            (false, false) => Some(Self {
                below: c.below.saturating_add(spell),
                since: t,
                solvent: true,
            }),
            (true, _) if spell >= wait.0 => Self::seen(None, short, t, wait),
            (true, true) => Some(Self {
                below: c.below,
                since: t,
                solvent: false,
            }),
            (true, false) => Some(c),
        }
    }

    /// Whether the account has had a shortfall for `wait` by `t`, and has
    /// one.
    pub(crate) fn is_over(&self, t: SimTime, wait: SimDuration) -> bool {
        !self.solvent && self.below.saturating_add(t.0.saturating_sub(self.since.0)) >= wait.0
    }
}

/// What each of `needs` (at least 0) gets of `free`: all of it when `free`
/// covers them together, otherwise `floor(free * need / total)`, and the
/// quanta the floors leave, one each, to the first ones that need any. Never
/// more than `free` in all.
///
/// # Errors
///
/// An arithmetic overflow.
pub(crate) fn share_out(free: i128, needs: &[i128]) -> Result<Vec<i128>, &'static str> {
    const OVERFLOW: &str = "fund share overflow";
    let free = free.max(0);
    let mut total = 0_i128;
    for n in needs {
        total = total.checked_add(*n).ok_or(OVERFLOW)?;
    }
    if total <= free {
        return Ok(needs.to_vec());
    }
    let mut left = free;
    let mut out = Vec::with_capacity(needs.len());
    for n in needs {
        let share = free
            .checked_mul(*n)
            .and_then(|p| p.checked_div(total))
            .ok_or(OVERFLOW)?;
        left = left.checked_sub(share).ok_or(OVERFLOW)?;
        out.push(share);
    }
    for (share, need) in out.iter_mut().zip(needs) {
        if left == 0 {
            break;
        }
        if *need > 0 {
            *share = share.checked_add(1).ok_or(OVERFLOW)?;
            left = left.checked_sub(1).ok_or(OVERFLOW)?;
        }
    }
    Ok(out)
}

impl LiquidationParams {
    /// The slippage cap of an order on an instrument of `kind`.
    #[must_use]
    pub fn slippage_of(&self, kind: InstrumentKind) -> Decimal {
        match kind {
            InstrumentKind::Option { .. } => self.option_max_slippage.unwrap_or(self.max_slippage),
            InstrumentKind::Spot | InstrumentKind::Future | InstrumentKind::Perpetual => {
                self.max_slippage
            }
        }
    }

    /// The ECON and ADR 0014 domains.
    ///
    /// # Errors
    ///
    /// The name of the first field out of its domain.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.max_slippage < Decimal::ZERO || self.max_slippage >= Decimal::ONE {
            return Err("liq.max_slippage");
        }
        if self
            .option_max_slippage
            .is_some_and(|s| s < Decimal::ZERO || s >= Decimal::ONE)
        {
            return Err("liq.option_max_slippage");
        }
        if self.bankrupt_wait.is_some_and(|w| w.0 == 0) {
            return Err("liq.bankrupt_wait");
        }
        if self.max_levels == 0 {
            return Err("liq.max_levels");
        }
        // margin-rs 0.3 sorts the plan by maintenance itself and has no
        // ordering option: `cash-first` is refused until a release offers it
        // (ADR 0014 section 4.1, coordinator decision (a)).
        if self.order != Order::LargestMm {
            return Err("liq.order");
        }
        Ok(())
    }

    /// [`Self::validate`] for a run under `rule`: the maintenance buffer
    /// needs an M2 rule.
    ///
    /// # Errors
    ///
    /// The name of the first field out of its domain.
    pub fn validate_under(
        &self,
        rule: &crate::scenario_margin::MarginRule,
    ) -> Result<(), &'static str> {
        self.validate()?;
        if self.target == Target::MaintenanceBuffer && rule.pm().is_some() {
            return Err("liq.target");
        }
        Ok(())
    }
}

/// How one pass ends (ADR 0014 section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The view is `Healthy`: the liquidation ends.
    Recovered,
    /// Work remains: the account is due again at the next view.
    Open,
    /// Flat, with a shortfall the fund does not cover (XM3-11a has no fund
    /// draw: the whole shortfall stays in `debt`).
    Uncovered,
    /// margin-rs could not plan within its search budget: nothing is sent
    /// beyond the spot sale, no draw is made, and the account stays in
    /// liquidation, due again at the next view (XM3-11b).
    PlanUnavailable,
    /// Flat, and the fund covered the whole shortfall (XM3-12).
    ClosedCovered,
    /// Closed by auto-deleveraging with the shortfall fully allocated
    /// (XM3-12).
    ClosedByAdl,
}

impl Outcome {
    /// True when the pass ends the liquidation; false when the venue keeps
    /// working on the account at the next view (`Open`,
    /// `PlanUnavailable`), which every edge reports as still started (QA
    /// N35).
    #[must_use]
    pub const fn ends(self) -> bool {
        !matches!(self, Self::Open | Self::PlanUnavailable)
    }
}

/// One close of an ADL (ADR 0014 section 5 "Output").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdlRecordLine {
    /// The instrument.
    pub instrument: InstrumentId,
    /// The counterparty.
    pub counterparty: AccountId,
    /// Its rank on the instrument, from 0.
    pub rank: u32,
    /// Lots closed.
    pub lots: Lots,
    /// True if closed at the mark: a bankrupt counterparty, or no shift under
    /// `liq.bankrupt_wait`.
    pub at_mark: bool,
    /// The execution of the bankrupt side.
    pub exec_bankrupt: ExecId,
    /// The execution of the counterparty side.
    pub exec_counterparty: ExecId,
}

/// An ADL of one bankrupt account: the integers of section 5 and its
/// closes in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdlRecord {
    /// The bankrupt account.
    pub account: AccountId,
    /// `Y`, the shortfall the fund cannot cover.
    pub y: i128,
    /// `Y'`, the part carried by shifted prices.
    pub y_prime: i128,
    /// `N`, the closed value against counterparties that are not bankrupt.
    pub n: i128,
    /// `N_all`, the whole closed value.
    pub n_all: i128,
    /// The closes.
    pub lines: Vec<AdlRecordLine>,
}

/// `insurance.*` and `adl.*` (ADR 0014 sections 4 and 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FundParams {
    /// `insurance.endowment_usdc`, in quanta, posted at `t_0`.
    pub endowment: i128,
    /// `adl.max_shift`, in `[0, 1)`. Default 0.10.
    pub max_shift: Decimal,
}

impl FundParams {
    /// The largest endowment, in cash quanta: 10^18, a trillion USDC at the
    /// default quantum. The ledger posts it from `EXTERNAL`, whose balance
    /// must stay in range with every other endowment.
    pub const MAX_ENDOWMENT: i128 = 1_000_000_000_000_000_000;

    /// The domains: `0 <= insurance.endowment_usdc <= MAX_ENDOWMENT` and
    /// `adl.max_shift` in `[0, 1)`.
    ///
    /// # Errors
    ///
    /// The name of the first field out of its domain.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.endowment < 0 || self.endowment > Self::MAX_ENDOWMENT {
            return Err("insurance.endowment_usdc");
        }
        if self.max_shift < Decimal::ZERO || self.max_shift >= Decimal::ONE {
            return Err("adl.max_shift");
        }
        Ok(())
    }
}

/// One reduce-only order of the plan, as the core sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanOrder {
    /// The instrument.
    pub instrument: InstrumentId,
    /// The side, opposite to the position.
    pub side: Side,
    /// Lots.
    pub qty: Lots,
    /// The limit, on the tick grid and within the slippage cap.
    pub limit: Ticks,
}

/// A taped record of sub-step 2.9.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiquidationRecord {
    /// Output of 2.8: the accounts due at `t`, in id order; the driver
    /// pushes `(t, 2, 9)` on it.
    Due(Vec<AccountId>),
    /// A pass starts, with the reassessed view.
    Started(CollateralView),
    /// The plan: its rule and its orders in execution order.
    Plan {
        /// The account.
        account: AccountId,
        /// The margin rule's id and version.
        rule: String,
        /// The orders.
        orders: Vec<PlanOrder>,
    },
    /// An ADL (section 5).
    Adl(AdlRecord),
    /// An earmark of the fund set or released (section 4).
    Earmark {
        /// The account.
        account: AccountId,
        /// Quanta.
        amount: i128,
        /// True when set, false when released.
        set: bool,
    },
    /// A pass ends, or (outcome `Recovered`, with no `Started`) an account in
    /// liquidation is found `Healthy` by a view.
    Ended {
        /// The account.
        account: AccountId,
        /// The outcome.
        outcome: Outcome,
    },
}

/// The fewest lots of a spot sale whose proceeds, net of the maximum taker
/// fee, reach `need` quanta, walking `bids` (price, lots, proceeds per lot
/// net of fee) from the best; at most `holding` lots. `None` when the
/// holding is empty or nothing is needed. When the visible bids do not reach
/// the need, the holding, for what rests unseen, but no more than they show or
/// than one order of `max_qty` lots takes, whichever is more: the rest is
/// offered at the next pass (QA P72).
///
/// # Errors
///
/// An arithmetic overflow.
pub fn spot_sale_size(
    need: i128,
    holding: u64,
    max_qty: u64,
    bids: &[(Ticks, u64, i128)],
) -> Result<Option<u64>, &'static str> {
    const OVERFLOW: &str = "spot sale size overflow";
    if holding == 0 || need <= 0 {
        return Ok(None);
    }
    let mut lots = 0_u64;
    let mut proceeds = 0_i128;
    for (_, size, per_lot) in bids {
        if *per_lot <= 0 {
            continue;
        }
        let missing = need.checked_sub(proceeds).ok_or(OVERFLOW)?;
        // ceil(missing / per_lot), both positive.
        let wanted = missing
            .checked_div(*per_lot)
            .zip(missing.checked_rem(*per_lot))
            .and_then(|(q, r)| q.checked_add(i128::from(r > 0)))
            .ok_or(OVERFLOW)?;
        let wanted = u64::try_from(wanted).unwrap_or(u64::MAX);
        let room = holding.checked_sub(lots).ok_or(OVERFLOW)?;
        let take = wanted.min(*size).min(room);
        lots = lots.checked_add(take).ok_or(OVERFLOW)?;
        let got = i128::from(take).checked_mul(*per_lot).ok_or(OVERFLOW)?;
        proceeds = proceeds.checked_add(got).ok_or(OVERFLOW)?;
        if proceeds >= need || lots == holding {
            return Ok(Some(lots));
        }
    }
    Ok(Some(holding.min(lots.max(max_qty))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sale_takes_the_fewest_lots_that_cover_the_need() {
        let bids = [(Ticks(100), 5, 10), (Ticks(99), 10, 9)];
        // 5 lots give 50; 3 more at 9 give 77 >= 70.
        assert_eq!(spot_sale_size(70, 100, 1_000, &bids), Ok(Some(8)));
        assert_eq!(spot_sale_size(50, 100, 1_000, &bids), Ok(Some(5)));
        assert_eq!(spot_sale_size(1, 100, 1_000, &bids), Ok(Some(1)));
    }

    #[test]
    fn the_sale_is_capped_by_the_holding_and_offers_it_all_when_short() {
        let bids = [(Ticks(100), 5, 10)];
        assert_eq!(spot_sale_size(1_000, 3, 1_000, &bids), Ok(Some(3)));
        assert_eq!(spot_sale_size(1_000, 50, 1_000, &bids), Ok(Some(50)));
        assert_eq!(spot_sale_size(1_000, 50, 1_000, &[]), Ok(Some(50)));
    }

    /// QA P72: an order over `max_qty` is refused, so a holding over it is
    /// not asked for whole.
    #[test]
    fn a_short_sale_asks_for_no_more_than_an_order_takes_or_the_bids_show() {
        let bids = [(Ticks(100), 5, 10)];
        assert_eq!(spot_sale_size(1_000, 50, 20, &bids), Ok(Some(20)));
        assert_eq!(spot_sale_size(1_000, 50, 20, &[]), Ok(Some(20)));
        assert_eq!(spot_sale_size(1_000, 20, 20, &bids), Ok(Some(20)));
        // The bids show more than an order takes: the caller splits it.
        let deep = [(Ticks(100), 30, 10)];
        assert_eq!(spot_sale_size(1_000, 50, 20, &deep), Ok(Some(30)));
        assert_eq!(spot_sale_size(250, 50, 20, &deep), Ok(Some(25)));
    }

    #[test]
    fn nothing_is_sold_without_need_or_holding() {
        let bids = [(Ticks(100), 5, 10)];
        assert_eq!(spot_sale_size(0, 50, 1_000, &bids), Ok(None));
        assert_eq!(spot_sale_size(10, 0, 1_000, &bids), Ok(None));
    }

    /// xynthex#2: cash -5, A losing (upnl -50, mm 50), B winning (upnl
    /// +10, mm 25). `largest-mm` closes A first (cash -55, then -45);
    /// `cash-first` closes B first (cash +5, then -45).
    #[test]
    fn the_issue_example_under_each_order() {
        let a = Ranked {
            instrument: InstrumentId(1),
            mm: 50,
            cash: -50,
        };
        let b = Ranked {
            instrument: InstrumentId(2),
            mm: 25,
            cash: 10,
        };
        let path = |order: Order| {
            let mut ps = [b, a];
            order.sort(&mut ps);
            let mut cash = -5;
            let mut out = Vec::new();
            for p in ps {
                cash += p.cash;
                out.push((p.instrument, cash));
            }
            out
        };
        assert_eq!(
            path(Order::LargestMm),
            vec![(InstrumentId(1), -55), (InstrumentId(2), -45)]
        );
        assert_eq!(
            path(Order::CashFirst),
            vec![(InstrumentId(2), 5), (InstrumentId(1), -45)]
        );
        // Ties, fed out of order: ids 1, 3, 2 with mm 3, 7, 7 and equal
        // cash. Both orders give 2, 3 (mm 7, by id) then 1.
        let r = |id, mm| Ranked {
            instrument: InstrumentId(id),
            mm,
            cash: 1,
        };
        for order in [Order::LargestMm, Order::CashFirst] {
            let mut ps = [r(1, 3), r(3, 7), r(2, 7)];
            order.sort(&mut ps);
            let ids: Vec<u32> = ps.iter().map(|p| p.instrument.0).collect();
            assert_eq!(ids, vec![2, 3, 1], "{order:?}");
        }
        // Cash first: more cash wins over a larger mm.
        let mut ps = [r(1, 7), Ranked { cash: 2, ..r(2, 3) }];
        Order::CashFirst.sort(&mut ps);
        assert_eq!(ps[0].instrument, InstrumentId(2));
    }

    /// `largest-mm` is the default and validates; `cash-first` parses but
    /// is refused until margin-rs offers the ordering.
    #[test]
    fn cash_first_is_refused() {
        assert_eq!(Order::default(), Order::LargestMm);
        for o in [Order::LargestMm, Order::CashFirst] {
            assert_eq!(Order::parse(o.as_str()), Ok(o));
        }
        assert_eq!(Order::parse("smallest-mm"), Err("liq.order"));
        let mut p = LiquidationParams {
            max_slippage: Decimal::new(5, 2),
            option_max_slippage: None,
            max_levels: 1,
            target: Target::Maintenance,
            order: Order::LargestMm,
            bankrupt_wait: None,
        };
        assert_eq!(p.validate(), Ok(()));
        p.order = Order::CashFirst;
        assert_eq!(p.validate(), Err("liq.order"));
    }

    /// QA P70: an option has its own cap, the rest the common one; without it
    /// an option has the common one, as every run recorded before.
    #[test]
    fn an_option_has_its_own_slippage_cap() {
        let option = InstrumentKind::Option {
            strike: 100,
            right: xynthex_types::OptionRight::Put,
        };
        let mut p = LiquidationParams {
            max_slippage: Decimal::new(1, 2),
            option_max_slippage: None,
            max_levels: 1,
            target: Target::Maintenance,
            order: Order::LargestMm,
            bankrupt_wait: None,
        };
        assert_eq!(p.slippage_of(option), Decimal::new(1, 2));
        p.option_max_slippage = Some(Decimal::new(5, 2));
        assert_eq!(p.slippage_of(option), Decimal::new(5, 2));
        for kind in [
            InstrumentKind::Spot,
            InstrumentKind::Future,
            InstrumentKind::Perpetual,
        ] {
            assert_eq!(p.slippage_of(kind), Decimal::new(1, 2), "{kind:?}");
        }
    }

    /// QA N33: an option's allowance is the largest of 5 % of the mark, 0.1 %
    /// of the index and two ticks; a linear cap is 5 % of the mark.
    #[test]
    fn an_option_has_a_slippage_allowance_at_a_zero_mark() {
        let d = |n, s| Decimal::new(n, s);
        let cap = |side, mark, tick, index| slippage_cap(side, mark, tick, index, d(5, 2)).unwrap();
        let index = Some(d(1_000, 0));
        assert_eq!(cap(Side::Buy, d(0, 0), d(1, 2), index), d(1, 0));
        assert_eq!(cap(Side::Buy, d(100, 0), d(1, 2), index), d(105, 0));
        assert_eq!(cap(Side::Sell, d(100, 0), d(1, 2), index), d(95, 0));
        assert_eq!(cap(Side::Sell, d(5, 1), d(1, 2), index), d(1, 2));
        assert_eq!(cap(Side::Sell, d(0, 0), d(1, 2), index), d(1, 2));
        // A coarse tick: two of them.
        assert_eq!(cap(Side::Buy, d(0, 0), d(5, 0), index), d(10, 0));
        assert_eq!(cap(Side::Buy, d(100, 0), d(1, 2), None), d(105, 0));
        assert_eq!(cap(Side::Sell, d(100, 0), d(1, 2), None), d(95, 0));
    }

    #[test]
    fn the_domains_are_checked() {
        let ok = LiquidationParams {
            max_slippage: Decimal::new(5, 2),
            option_max_slippage: None,
            max_levels: 1,
            target: Target::Maintenance,
            order: crate::liquidation::Order::LargestMm,
            bankrupt_wait: None,
        };
        assert_eq!(ok.validate(), Ok(()));
        let cap = LiquidationParams {
            max_slippage: Decimal::ONE,
            ..ok
        };
        assert_eq!(cap.validate(), Err("liq.max_slippage"));
        for (slip, want) in [
            (Decimal::new(-1, 2), Err("liq.option_max_slippage")),
            (Decimal::ONE, Err("liq.option_max_slippage")),
            (Decimal::ZERO, Ok(())),
            (Decimal::new(99, 2), Ok(())),
        ] {
            let option = LiquidationParams {
                option_max_slippage: Some(slip),
                ..ok
            };
            assert_eq!(option.validate(), want, "{slip}");
        }
        let levels = LiquidationParams {
            max_levels: 0,
            ..ok
        };
        assert_eq!(levels.validate(), Err("liq.max_levels"));
    }

    /// The shares of the fund: everything when it covers them together;
    /// otherwise floors, and the quanta left one each in order, never more
    /// than a need or than the fund.
    #[test]
    fn the_fund_is_shared_by_floors_and_a_fixed_order() {
        assert_eq!(share_out(10, &[3, 7]).unwrap(), vec![3, 7]);
        assert_eq!(share_out(10, &[7, 7, 7]).unwrap(), vec![4, 3, 3]);
        assert_eq!(share_out(2, &[0, 5, 5, 5]).unwrap(), vec![0, 1, 1, 0]);
        assert_eq!(share_out(0, &[1, 2]).unwrap(), vec![0, 0]);
        assert_eq!(share_out(-5, &[1]).unwrap(), vec![0]);
        assert_eq!(share_out(5, &[]).unwrap(), Vec::<i128>::new());
        assert!(share_out(i128::MAX - 1, &[i128::MAX]).is_err());
        for free in 0..40 {
            for needs in [[1, 2, 30], [9, 9, 9], [0, 1, 39], [13, 1, 13]] {
                let shares = share_out(free, &needs).unwrap();
                let total: i128 = needs.iter().sum();
                assert_eq!(shares.iter().sum::<i128>(), free.min(total));
                assert!(shares.iter().zip(&needs).all(|(s, n)| *s >= 0 && s <= n));
            }
        }
    }

    /// The clock of a shortfall counts only the time with one, and forgets
    /// it after a whole wait without.
    #[test]
    fn the_clock_counts_the_time_with_a_shortfall() {
        let wait = SimDuration(30);
        let run = |views: &[(u64, bool)]| {
            let mut c = None;
            for (t, short) in views {
                c = BankruptClock::seen(c, *short, SimTime(*t), wait);
            }
            c
        };
        let over = |views: &[(u64, bool)]| {
            let t = SimTime(views.last().unwrap().0);
            run(views).is_some_and(|c| c.is_over(t, wait))
        };
        assert_eq!(run(&[(5, false)]), None);
        assert!(!over(&[(5, true), (34, true)]));
        assert!(over(&[(5, true), (35, true)]));
        // Blinks do not put it off: 10 and 10 and 10 below zero.
        let blinks = [(0, true), (10, false), (11, true), (21, false), (22, true)];
        assert!(!over(&[&blinks[..], &[(31, true)]].concat()));
        assert!(over(&[&blinks[..], &[(32, true)]].concat()));
        // Above zero it is never over, whatever it has counted.
        assert!(!over(&[(0, true), (40, false)]));
        // A whole wait above zero forgets it.
        assert_eq!(run(&[(0, true), (29, false), (59, false)]), None);
        assert!(!over(&[(0, true), (29, false), (59, true), (60, true)]));
    }
}
