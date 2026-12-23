//! The M2 collateral contract (ECON 11, ADR 0009): `CollateralView`, account
//! states, `debt`, per-position margin rounded up, and the pre-trade rule for
//! risk-increasing and risk-reducing orders.
//!
//! The view reads the ledger and the published marks; it changes nothing.
//! Wiring the pre-trade rule into admission is XM2-11.

use super::{Asset, Ledger, LedgerAccount, LedgerError, Result, Side};
use std::collections::{BTreeMap, BTreeSet};
use xynthex_types::{
    AccountId, CashQ, CashQuantum, Decimal, Exact, Factor, InstrumentId, InstrumentKind,
    InstrumentSpec, Lots, OptionRight, Ticks, round_flow, round_margin_up, round_option_mm_up,
};

/// The rates of the M2 rule (ECON 11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarginParams {
    /// Futures and perp initial margin rate. Default 0.10.
    pub im_rate: Decimal,
    /// Futures and perp maintenance margin rate. Default 0.05.
    pub mm_rate: Decimal,
    /// Short option rate on the index. Default 0.15.
    pub opt_im: Decimal,
    /// Short option floor on the index. Default 0.10.
    pub opt_floor: Decimal,
    /// XYZ per base quantum (the spot lot), to value XYZ in equity.
    pub base_quantum: Decimal,
}

impl Default for MarginParams {
    fn default() -> Self {
        Self {
            im_rate: Decimal::new(10, 2),
            mm_rate: Decimal::new(5, 2),
            opt_im: Decimal::new(15, 2),
            opt_floor: Decimal::new(10, 2),
            base_quantum: Decimal::new(1, 3),
        }
    }
}

/// An account's state (ECON 11.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AccountState {
    /// Every order allowed, subject to the pre-trade check.
    Healthy,
    /// `collateral < mm`: only risk-reducing orders.
    ReduceOnly,
    /// Negative cash or equity: only risk-reducing orders, and it stays here
    /// until `cash >= 0` and `collateral >= mm`.
    Default,
}

impl AccountState {
    /// The state of ECON 11.1 from the view's figures and the state at the
    /// previous view (`None` for the first one).
    #[must_use]
    pub const fn of(
        cash: i128,
        equity: i128,
        collateral: i128,
        mm: i128,
        previous: Option<Self>,
    ) -> Self {
        if cash < 0 || equity < 0 || (matches!(previous, Some(Self::Default)) && collateral < mm) {
            Self::Default
        } else if collateral < mm {
            Self::ReduceOnly
        } else {
            Self::Healthy
        }
    }
}

/// What margin-rs reads (ECON 11.1). Amounts are cash quanta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollateralView {
    /// The account.
    pub account: AccountId,
    /// USDC balance.
    pub cash_usdc: i128,
    /// XYZ balance, in base quanta.
    pub xyz: i128,
    /// ECON 10.3.
    pub equity: i128,
    /// Cash, plus futures and perp `upnl`, minus short option marks.
    pub collateral: i128,
    /// Exact sum of the per-position initial margins, each rounded up.
    pub im: i128,
    /// Exact sum of the per-position maintenance margins, each rounded up.
    pub mm: i128,
    /// The state.
    pub state: AccountState,
    /// `max(0, -cash_usdc)`.
    pub debt: i128,
}

/// One position's terms of a collateral view, or their sums (XM8-22): cash
/// quanta, each term rounded as the view rounds it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PositionTerms {
    /// Its part of `equity`: `upnl`, or an option's value.
    pub(crate) equity: i128,
    /// Its part of `collateral`: `upnl`, or a short option's value.
    pub(crate) collateral: i128,
    /// Its initial margin.
    pub(crate) im: i128,
    /// Its maintenance margin.
    pub(crate) mm: i128,
}

/// The published values a view reads: the index and each instrument's mark.
pub trait Prices {
    /// `I_t`.
    fn index(&self) -> Decimal;
    /// The published mark of `instrument`, if any.
    fn mark(&self, instrument: InstrumentId) -> Option<Decimal>;
}

/// One order for the pre-trade rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderRisk {
    /// The instrument.
    pub instrument: InstrumentId,
    /// The side.
    pub side: Side,
    /// Open quantity in lots.
    pub qty: u64,
    /// Its limit in ticks (the collar limit for a market order).
    pub price: Ticks,
}

/// The account's resting orders on the rule's terms.
#[derive(Debug, Clone, Copy, Default)]
pub struct Resting<'a> {
    /// Lots of resting risk-reducing orders on the order's instrument.
    pub reducing: u64,
    /// Resting risk-increasing orders, counted as filled.
    pub increasing: &'a [OrderRisk],
}

/// The outcome of the pre-trade rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreTrade {
    /// Accepted as risk-reducing: no margin test (ECON 11.2, review finding E3).
    RiskReducing,
    /// Accepted: `collateral - max fee >= im` with resting orders filled.
    Covered,
    /// Rejected.
    InsufficientCollateral,
    /// Rejected: the account may only reduce risk.
    ReduceOnly,
}

fn add(a: i128, b: i128) -> Result<i128> {
    a.checked_add(b).ok_or(LedgerError::InvalidInput {
        reason: "collateral overflow",
    })
}

fn signed(side: Side, qty: u64) -> Result<i64> {
    let q = i64::try_from(qty).map_err(|_| LedgerError::InvalidInput {
        reason: "order size",
    })?;
    Ok(match side {
        Side::Buy => q,
        Side::Sell => -q,
    })
}

impl Ledger {
    fn mark_of(prices: &impl Prices, id: InstrumentId) -> Result<Decimal> {
        mark_of(prices, id)
    }

    /// `Qc * M * value`, rounded half to even to cash quanta.
    pub(crate) fn value(&self, id: InstrumentId, q: i64, price: Decimal) -> Result<i128> {
        self.memo
            .value((id, q, price), || self.value_exact(id, q, price))
    }

    fn value_exact(&self, id: InstrumentId, q: i64, price: Decimal) -> Result<i128> {
        let spec = self.instrument(id)?.spec.spec();
        let exact = Exact::product(
            &[
                Factor::Int(i128::from(q)),
                Factor::Dec(spec.lot),
                Factor::Dec(spec.contract_size),
                Factor::Dec(price),
            ],
            "position value",
        )?;
        Ok(round_flow(&exact, self.c_q)?.get())
    }

    /// The `(instrument, im, mm)` of each open position of `account`, in
    /// instrument order, each rounded up once (ECON 2.2 rule 6): the terms
    /// the collateral view sums (XM3-10, the per-position comparison with
    /// margin-rs `linear-im/1`).
    ///
    /// # Errors
    ///
    /// As [`Ledger::collateral_view`].
    pub fn position_margins(
        &self,
        account: AccountId,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Result<Vec<(InstrumentId, i128, i128)>> {
        self.account_positions(account)
            .into_iter()
            .map(|(id, q)| {
                let (im, mm) = self.position_margin(id, q, prices, params)?;
                Ok((id, im, mm))
            })
            .collect()
    }

    /// The `(im, mm)` of one position of `q` lots, each rounded up once
    /// (ECON 2.2 rule 6). Spot and long options carry none.
    pub(crate) fn position_margin(
        &self,
        id: InstrumentId,
        q: i64,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Result<(i128, i128)> {
        let key = (id, q, prices.mark(id), prices.index());
        self.memo.margin(params, key, || {
            self.position_margin_exact(id, q, prices, params)
        })
    }

    fn position_margin_exact(
        &self,
        id: InstrumentId,
        q: i64,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Result<(i128, i128)> {
        let spec = self.instrument(id)?.spec.spec();
        position_margin_of(spec, id, q, prices, params, self.c_q)
    }

    fn margins(
        &self,
        positions: &BTreeMap<InstrumentId, i64>,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Result<(i128, i128)> {
        let (mut im, mut mm) = (0_i128, 0_i128);
        for (id, q) in positions {
            let (i, m) = self.position_margin(*id, *q, prices, params)?;
            im = add(im, i)?;
            mm = add(mm, m)?;
        }
        Ok((im, mm))
    }

    pub(crate) fn account_positions(&self, account: AccountId) -> BTreeMap<InstrumentId, i64> {
        // The map is ordered by account first: the account's positions are
        // one range, read without visiting any other account's.
        let all = (account, InstrumentId(u32::MIN))..=(account, InstrumentId(u32::MAX));
        self.positions
            .range(all)
            .filter(|(_, p)| p.q != 0)
            .map(|((_, id), p)| (*id, p.q))
            .collect()
    }

    /// The account's `CollateralView` at the published `prices`, given its
    /// state at the previous view (`None` for the first one).
    ///
    /// # Errors
    ///
    /// [`LedgerError::UnknownAccount`], a position without a published
    /// mark, or an arithmetic error.
    pub fn collateral_view(
        &self,
        account: AccountId,
        prices: &impl Prices,
        params: &MarginParams,
        previous: Option<AccountState>,
    ) -> Result<CollateralView> {
        let cash = self.balance(LedgerAccount::Participant(account), Asset::Quote)?;
        let xyz = self.balance(LedgerAccount::Participant(account), Asset::Base)?;
        let xyz_value = {
            let exact = Exact::product(
                &[
                    Factor::Int(xyz),
                    Factor::Dec(params.base_quantum),
                    Factor::Dec(prices.index()),
                ],
                "xyz value",
            )?;
            round_flow(&exact, self.c_q)?.get()
        };
        let positions = self.account_positions(account);
        let (mut equity, mut collateral) = (add(cash, xyz_value)?, cash);
        for (id, q) in &positions {
            match self.instrument(*id)?.spec.spec().kind {
                InstrumentKind::Spot => {}
                InstrumentKind::Future | InstrumentKind::Perpetual => {
                    let upnl = self.upnl(account, *id, Self::mark_of(prices, *id)?)?.get();
                    equity = add(equity, upnl)?;
                    collateral = add(collateral, upnl)?;
                }
                InstrumentKind::Option { .. } => {
                    let value = self.value(*id, *q, Self::mark_of(prices, *id)?)?;
                    equity = add(equity, value)?;
                    if *q < 0 {
                        collateral = add(collateral, value)?;
                    }
                }
            }
        }
        let (im, mm) = self.margins(&positions, prices, params)?;
        let state = AccountState::of(cash, equity, collateral, mm, previous);
        Ok(CollateralView {
            account,
            cash_usdc: cash,
            xyz,
            equity,
            collateral,
            im,
            mm,
            state,
            debt: cash.checked_neg().unwrap_or(i128::MAX).max(0),
        })
    }

    /// One open position's four terms of the collateral view (XM8-22,
    /// `docs/design/incremental-valuation.md` section 2): its part of the
    /// equity, its part of the collateral, its initial and maintenance
    /// margin. Each is the figure [`Ledger::collateral_view`] adds for it,
    /// with the same rounding, so their exact sums are the view's.
    ///
    /// # Errors
    ///
    /// As [`Ledger::collateral_view`] for that position.
    pub(crate) fn position_terms(
        &self,
        account: AccountId,
        id: InstrumentId,
        q: i64,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Result<PositionTerms> {
        let (equity, collateral) = match self.instrument(id)?.spec.spec().kind {
            InstrumentKind::Spot => (0, 0),
            InstrumentKind::Future | InstrumentKind::Perpetual => {
                let upnl = self.upnl(account, id, Self::mark_of(prices, id)?)?.get();
                (upnl, upnl)
            }
            InstrumentKind::Option { .. } => {
                let value = self.value(id, q, Self::mark_of(prices, id)?)?;
                (value, if q < 0 { value } else { 0 })
            }
        };
        let (im, mm) = self.position_margin(id, q, prices, params)?;
        Ok(PositionTerms {
            equity,
            collateral,
            im,
            mm,
        })
    }

    /// The account's view from the sums of its positions' terms (
    /// [`Ledger::position_terms`], summed by the valuation records): the
    /// balances and the XYZ value as [`Ledger::collateral_view`] reads
    /// them, plus `sums`.
    ///
    /// # Errors
    ///
    /// As [`Ledger::collateral_view`].
    pub(crate) fn collateral_view_of_sums(
        &self,
        account: AccountId,
        prices: &impl Prices,
        params: &MarginParams,
        previous: Option<AccountState>,
        sums: PositionTerms,
    ) -> Result<CollateralView> {
        let cash = self.balance(LedgerAccount::Participant(account), Asset::Quote)?;
        let xyz = self.balance(LedgerAccount::Participant(account), Asset::Base)?;
        let xyz_value = {
            let exact = Exact::product(
                &[
                    Factor::Int(xyz),
                    Factor::Dec(params.base_quantum),
                    Factor::Dec(prices.index()),
                ],
                "xyz value",
            )?;
            round_flow(&exact, self.c_q)?.get()
        };
        let equity = add(add(cash, xyz_value)?, sums.equity)?;
        let collateral = add(cash, sums.collateral)?;
        let state = AccountState::of(cash, equity, collateral, sums.mm, previous);
        Ok(CollateralView {
            account,
            cash_usdc: cash,
            xyz,
            equity,
            collateral,
            im: sums.im,
            mm: sums.mm,
            state,
            debt: cash.checked_neg().unwrap_or(i128::MAX).max(0),
        })
    }

    /// True if `order` can only lower the position on its instrument
    /// (ECON 11.2, review finding E3): opposite to `Q`, at most `|Q|` minus the
    /// account's resting reducing orders there, and neither a spot buy nor
    /// a long option purchase.
    ///
    /// # Errors
    ///
    /// [`LedgerError::UnknownInstrument`].
    pub fn is_risk_reducing(
        &self,
        account: AccountId,
        order: &OrderRisk,
        resting_reducing: u64,
    ) -> Result<bool> {
        let kind = self.instrument(order.instrument)?.spec.spec().kind;
        let q = self.position(account, order.instrument).q;
        let risk_kind = match kind {
            InstrumentKind::Spot => risk_rs::InstrumentKind::Spot,
            InstrumentKind::Future | InstrumentKind::Perpetual => {
                risk_rs::InstrumentKind::LinearFutureOrPerp
            }
            InstrumentKind::Option { .. } => risk_rs::InstrumentKind::Option,
        };
        let risk_side = match order.side {
            Side::Buy => risk_rs::Side::Buy,
            Side::Sell => risk_rs::Side::Sell,
        };
        Ok(risk_rs::is_per_instrument_reducing(
            risk_kind,
            risk_side,
            order.qty,
            i128::from(q),
            resting_reducing,
        ))
    }

    /// What `order` loses against the mark if it fills at its limit, at
    /// least 0 (QA N32): `max(0, cash - value)` of a buy, `max(0, value -
    /// cash)` of a sell, the `d_o` of [`Ledger::pre_trade_figures_v2`].
    /// Spot is valued at the index; a spot sell counts 0, since it only
    /// raises the collateral (XYZ carries none). An option with no mark yet
    /// is worth 0 to its buyer.
    ///
    /// # Errors
    ///
    /// As [`Ledger::collateral_view`].
    pub fn order_loss(&self, order: &OrderRisk, prices: &impl Prices) -> Result<i128> {
        let id = order.instrument;
        let kind = self.instrument(id)?.spec.spec().kind;
        if order.qty == 0 || (kind == InstrumentKind::Spot && order.side == Side::Sell) {
            return Ok(0);
        }
        let cash = self.order_cash(id, order.price, Lots(order.qty))?;
        let mark = match (kind, prices.mark(id)) {
            (InstrumentKind::Spot, _) => prices.index(),
            (_, Some(mark)) => mark,
            (InstrumentKind::Option { .. }, None) if order.side == Side::Buy => Decimal::ZERO,
            (_, None) => Self::mark_of(prices, id)?,
        };
        let value = self.value(id, signed(Side::Buy, order.qty)?, mark)?;
        let loss = match order.side {
            Side::Buy => cash.checked_sub(value),
            Side::Sell => value.checked_sub(cash),
        };
        Ok(loss
            .ok_or(LedgerError::InvalidInput {
                reason: "order loss overflow",
            })?
            .max(0))
    }

    /// What pays the loss of a risk-reducing `order` (QA N32): the
    /// collateral, or for the sale of a long option, which counts zero in
    /// the collateral, the equity. Such a sale only raises the collateral,
    /// so testing it there would refuse the sales that restore it.
    ///
    /// # Errors
    ///
    /// [`LedgerError::UnknownInstrument`].
    pub fn loss_budget(&self, view: &CollateralView, order: &OrderRisk) -> Result<i128> {
        let kind = self.instrument(order.instrument)?.spec.spec().kind;
        Ok(match (kind, order.side) {
            (InstrumentKind::Option { .. }, Side::Sell)
                if self.position(view.account, order.instrument).q > 0 =>
            {
                view.equity
            }
            _ => view.collateral,
        })
    }

    /// The pre-trade rule of ECON 11.2 for `order`, with the account's
    /// resting risk-increasing orders counted as filled and `max_fee`
    /// deducted. Spot and long option cash checks are XM2-11.
    ///
    /// # Errors
    ///
    /// As [`Ledger::collateral_view`].
    pub fn pre_trade(
        &self,
        view: &CollateralView,
        order: &OrderRisk,
        resting: &Resting<'_>,
        max_fee: CashQ,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Result<PreTrade> {
        if self.is_risk_reducing(view.account, order, resting.reducing)? {
            return Ok(PreTrade::RiskReducing);
        }
        if view.state != AccountState::Healthy {
            return Ok(PreTrade::ReduceOnly);
        }
        let (available, im) =
            self.pre_trade_figures(view, order, resting, max_fee, prices, params)?;
        Ok(if available >= im {
            PreTrade::Covered
        } else {
            PreTrade::InsufficientCollateral
        })
    }

    /// The two figures [`Ledger::pre_trade`] compares once the order is
    /// neither risk reducing nor refused for the account's state: the
    /// collateral with every increasing order filled at its limit, less
    /// `max_fee`, and the initial margin of the resulting positions, in
    /// quanta (`(available, im)`). Published for the clients' preview
    /// vectors (XM8-14).
    ///
    /// # Errors
    ///
    /// As [`Ledger::collateral_view`].
    pub fn pre_trade_figures(
        &self,
        view: &CollateralView,
        order: &OrderRisk,
        resting: &Resting<'_>,
        max_fee: CashQ,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Result<(i128, i128)> {
        let before = self.account_positions(view.account);
        let mut positions = before.clone();
        // Collateral once every order fills at its limit, valued as the
        // ledger values the resulting positions. The fill cash is exact
        // (`p * n * k_cash`). For a future or perp, cash plus `upnl` moves by
        // `round(new value) - round(old value) - signed fill cash`, whatever
        // part of the fill reduces; an option pays or receives the premium,
        // and its short mark is a liability on the whole position.
        let overflow = || LedgerError::InvalidInput {
            reason: "collateral overflow",
        };
        let mut collateral = view.collateral;
        for o in resting.increasing.iter().chain(std::iter::once(order)) {
            let q = signed(o.side, o.qty)?;
            let entry = positions.entry(o.instrument).or_default();
            *entry = entry.checked_add(q).ok_or_else(overflow)?;
            let spec = &self.instrument(o.instrument)?.spec;
            if matches!(spec.spec().kind, InstrumentKind::Spot) {
                continue;
            }
            let cash = self.order_cash(o.instrument, o.price, Lots(o.qty))?;
            collateral = match o.side {
                Side::Buy => collateral.checked_sub(cash),
                Side::Sell => collateral.checked_add(cash),
            }
            .ok_or_else(overflow)?;
        }
        for (id, q) in &positions {
            let old = before.get(id).copied().unwrap_or(0);
            if old == *q {
                continue;
            }
            let (old, new) = match self.instrument(*id)?.spec.spec().kind {
                InstrumentKind::Spot => continue,
                InstrumentKind::Future | InstrumentKind::Perpetual => (old, *q),
                InstrumentKind::Option { .. } => (old.min(0), (*q).min(0)),
            };
            let mark = Self::mark_of(prices, *id)?;
            let change = self
                .value(*id, new, mark)?
                .checked_sub(self.value(*id, old, mark)?)
                .ok_or_else(overflow)?;
            collateral = add(collateral, change)?;
        }
        let (im, _) = self.margins(&positions, prices, params)?;
        let available = collateral.checked_sub(max_fee.get()).ok_or_else(overflow)?;
        Ok((available, im))
    }

    /// The pre-trade rule of ECON 11.2 under `xynthex-m2/2`: as
    /// [`Ledger::pre_trade`], except [`Ledger::pre_trade_figures_v2`] bounds
    /// initial margin independently across buy and sell extremes and bounds
    /// collateral loss per order instead of netting opposite sides.
    ///
    /// # Errors
    ///
    /// As [`Ledger::collateral_view`].
    pub fn pre_trade_v2(
        &self,
        view: &CollateralView,
        order: &OrderRisk,
        resting: &Resting<'_>,
        max_fee: CashQ,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Result<PreTrade> {
        if self.is_risk_reducing(view.account, order, resting.reducing)? {
            return Ok(PreTrade::RiskReducing);
        }
        if view.state != AccountState::Healthy {
            return Ok(PreTrade::ReduceOnly);
        }
        let (available, im) =
            self.pre_trade_figures_v2(view, order, resting, max_fee, prices, params)?;
        Ok(if available >= im {
            PreTrade::Covered
        } else {
            PreTrade::InsufficientCollateral
        })
    }

    /// The `(available, im)` figures of [`Ledger::pre_trade_v2`] under
    /// `xynthex-m2/2` (ECON 11.2):
    ///
    /// - Initial margin per line is `max(im(q), im(q + buys), im(q - sells))`,
    ///   never netting resting buys against resting sells.
    /// - Mark-to-limit collateral loss per order is `max(0, d_o)` (for a buy,
    ///   `cash - value(qty, mark)`; for a sell, `value(qty, mark) - cash`),
    ///   summed without offsetting opposite-side gains. For a short option
    ///   (`q < 0`) whose buys exceed `|q|`, the buy loss is at least
    ///   `max(0, sum_buy_cash - value(|q|, mark))`.
    ///
    /// # Errors
    ///
    /// As [`Ledger::collateral_view`].
    pub fn pre_trade_figures_v2(
        &self,
        view: &CollateralView,
        order: &OrderRisk,
        resting: &Resting<'_>,
        max_fee: CashQ,
        prices: &impl Prices,
        params: &MarginParams,
    ) -> Result<(i128, i128)> {
        let overflow = || LedgerError::InvalidInput {
            reason: "collateral overflow",
        };
        let before = self.account_positions(view.account);
        let mut by_inst: BTreeMap<InstrumentId, Vec<&OrderRisk>> = BTreeMap::new();
        for o in resting.increasing.iter().chain(std::iter::once(order)) {
            by_inst.entry(o.instrument).or_default().push(o);
        }
        let mut ids: BTreeSet<InstrumentId> = before.keys().copied().collect();
        ids.extend(by_inst.keys().copied());

        let mut total_loss = 0_i128;
        let mut total_im = 0_i128;
        for id in ids {
            let kind = self.instrument(id)?.spec.spec().kind;
            if matches!(kind, InstrumentKind::Spot) {
                continue;
            }
            let q = before.get(&id).copied().unwrap_or(0);
            let mut buys = 0_i128;
            let mut sells = 0_i128;
            let mut buy_loss = 0_i128;
            let mut sell_loss = 0_i128;
            let mut buy_cash_sum = 0_i128;
            let mut has_active_order = false;
            if let Some(orders) = by_inst.get(&id) {
                for o in orders {
                    if o.qty == 0 {
                        continue;
                    }
                    has_active_order = true;
                    let qty_i64 = i64::try_from(o.qty).map_err(|_| overflow())?;
                    let cash = self.order_cash(id, o.price, Lots(o.qty))?;
                    let mark = Self::mark_of(prices, id)?;
                    let v = self.value(id, qty_i64, mark)?;
                    match o.side {
                        Side::Buy => {
                            buys = buys.checked_add(i128::from(o.qty)).ok_or_else(overflow)?;
                            buy_cash_sum = buy_cash_sum.checked_add(cash).ok_or_else(overflow)?;
                            let d = cash.checked_sub(v).ok_or_else(overflow)?.max(0);
                            buy_loss = buy_loss.checked_add(d).ok_or_else(overflow)?;
                        }
                        Side::Sell => {
                            sells = sells.checked_add(i128::from(o.qty)).ok_or_else(overflow)?;
                            let d = v.checked_sub(cash).ok_or_else(overflow)?.max(0);
                            sell_loss = sell_loss.checked_add(d).ok_or_else(overflow)?;
                        }
                    }
                }
            }
            if matches!(kind, InstrumentKind::Option { .. })
                && q < 0
                && buys > i128::from(q.unsigned_abs())
            {
                let mark = Self::mark_of(prices, id)?;
                let abs_q = i64::try_from(q.unsigned_abs()).map_err(|_| overflow())?;
                let short_val = self.value(id, abs_q, mark)?;
                let flip_loss = buy_cash_sum
                    .checked_sub(short_val)
                    .ok_or_else(overflow)?
                    .max(0);
                buy_loss = buy_loss.max(flip_loss);
            }
            let line_loss = buy_loss.checked_add(sell_loss).ok_or_else(overflow)?;
            total_loss = total_loss.checked_add(line_loss).ok_or_else(overflow)?;

            let q_buy = i64::try_from(i128::from(q).checked_add(buys).ok_or_else(overflow)?)
                .map_err(|_| overflow())?;
            let q_sell = i64::try_from(i128::from(q).checked_sub(sells).ok_or_else(overflow)?)
                .map_err(|_| overflow())?;
            if q != 0 || has_active_order {
                let (im_cur, _) = self.position_margin(id, q, prices, params)?;
                let (im_buy, _) = if buys > 0 {
                    self.position_margin(id, q_buy, prices, params)?
                } else {
                    (im_cur, 0)
                };
                let (im_sell, _) = if sells > 0 {
                    self.position_margin(id, q_sell, prices, params)?
                } else {
                    (im_cur, 0)
                };
                let im_line = im_cur.max(im_buy).max(im_sell);
                total_im = total_im.checked_add(im_line).ok_or_else(overflow)?;
            }
        }
        let collateral = view
            .collateral
            .checked_sub(total_loss)
            .ok_or_else(overflow)?;
        let available = collateral.checked_sub(max_fee.get()).ok_or_else(overflow)?;
        Ok((available, total_im))
    }
}

/// The `(im, mm)` of one position of `q` lots of `spec` under the M2
/// rule (ECON 11.2), each rounded up once (ECON 2.2 rule 6): what
/// [`Ledger::position_margins`] computes, for an edge with no ledger
/// (XM8-16). Spot and long options carry none.
///
/// # Errors
///
/// A linear position with no published mark, or an overflow.
pub fn position_margin_of(
    spec: &InstrumentSpec,
    id: InstrumentId,
    q: i64,
    prices: &impl Prices,
    params: &MarginParams,
    c_q: CashQuantum,
) -> Result<(i128, i128)> {
    let size = [
        Factor::Int(i128::from(q.unsigned_abs())),
        Factor::Dec(spec.lot),
        Factor::Dec(spec.contract_size),
    ];
    let rate = |r: Decimal, m: Decimal| -> Result<i128> {
        let mut factors = size.to_vec();
        factors.extend([Factor::Dec(r), Factor::Dec(m)]);
        let exact = Exact::product(&factors, "margin")?;
        Ok(round_margin_up(&exact, c_q)?.get())
    };
    match spec.kind {
        InstrumentKind::Spot => Ok((0, 0)),
        InstrumentKind::Future | InstrumentKind::Perpetual => {
            if q == 0 {
                return Ok((0, 0));
            }
            let mark = mark_of(prices, id)?;
            Ok((rate(params.im_rate, mark)?, rate(params.mm_rate, mark)?))
        }
        InstrumentKind::Option { strike, right } => {
            if q >= 0 {
                return Ok((0, 0));
            }
            let index = prices.index();
            let strike = Decimal::from(strike);
            let otm = match right {
                OptionRight::Call => strike - index,
                OptionRight::Put => index - strike,
            }
            .max(Decimal::ZERO);
            let fail = LedgerError::InvalidInput {
                reason: "option margin overflow",
            };
            let rated = params
                .opt_im
                .checked_mul(index)
                .and_then(|v| v.checked_sub(otm))
                .ok_or(fail.clone())?;
            let floor = params.opt_floor.checked_mul(index).ok_or(fail)?;
            let mut factors = size.to_vec();
            factors.push(Factor::Dec(rated.max(floor)));
            let exact = Exact::product(&factors, "option margin")?;
            Ok((
                round_margin_up(&exact, c_q)?.get(),
                round_option_mm_up(&exact, c_q)?.get(),
            ))
        }
    }
}

fn mark_of(prices: &impl Prices, id: InstrumentId) -> Result<Decimal> {
    prices.mark(id).ok_or(LedgerError::InvalidInput {
        reason: "a position has no published mark",
    })
}
