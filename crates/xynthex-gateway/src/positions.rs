//! Each position's economics in a held collateral view (ADR 0024; gateway.md
//! 13.8.4): the ledger's counters, the average entry price and the
//! unrealised PnL at the mark; and, priced only when asked for (REST
//! `includeGreeks`), an option's Greeks.
//!
//! The hub follows every position of an account with collateral views from
//! the committed outputs, in commit order, with the ledger's own functions
//! ([`apply_to_position`](xynthex_core::ledger::apply_to_position),
//! [`apply_adl_to_position`](xynthex_core::ledger::apply_adl_to_position),
//! [`upnl_of`] and the funding rounding of
//! [`round_flow`](xynthex_types::round_flow)), so the counters are the
//! core's.
//! Nothing here is a core input: it never reaches a record, an ingress item
//! or a hash.
//!
//! **Greeks.** An option is priced with the undiscounted Black-76 of
//! [`xynthex_kernels::b76`] on the forward published with its last mark
//! (the `OptionForward` of its expiry at that mark event), its strike and
//! the time `tau` from that mark to its expiry in years of 365 days. The
//! volatility is the one that prices the mark ([`xynthex_kernels::iv`],
//! inverted on the out of the money side through parity). `delta` is in
//! units of the underlying per unit, `gamma` per unit of the forward,
//! `vega` per volatility point (0.01) and `theta` per day (1/365 year).
//! When no volatility prices the mark (a mark at or below the model's
//! intrinsic value, above the cap, or no time left) the Greeks are the
//! intrinsic limit: `delta` 1 or -1 in the money and 0 otherwise, the
//! others 0, and no `iv`.
//!
//! **Totals per underlying** ([`totals`]) are the portfolio's: each
//! selected option position's Greeks plus each spot, future and perpetual
//! position's delta ([`linear_greeks`]), its size `lots * lot *
//! contractSize` in units of the underlying (delta 1 per unit), with
//! `gamma`, `vega` and `theta` 0.

use std::collections::BTreeMap;

use xynthex_core::ledger::{Position, PositionSide, upnl_of};
use xynthex_kernels::b76::greeks_decimal;
use xynthex_kernels::iv::{IvParams, Right, implied};
use xynthex_types::{
    AssetCode, Decimal, InstrumentId, InstrumentKind, OptionRight, SimTime, ValidatedSpec,
};

/// Decimal places of every computed value (entry price, implied volatility
/// and Greeks), rounded half to even.
pub const COMPUTED_DP: u32 = 12;

/// The volatility cap of the inversion: 1000 percent.
const SIGMA_MAX: u32 = 10;

/// Nanoseconds in a year of 365 days, as the core's `tau` (ECON 6.5).
const NS_PER_YEAR: u64 = 31_536_000_000_000_000;

/// One set of Greeks (see the module documentation for units).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GreekSet {
    /// Underlying units per unit (per unit) or in total (per position).
    pub delta: Decimal,
    /// Change of `delta` per unit of the forward.
    pub gamma: Decimal,
    /// USDC per volatility point.
    pub vega: Decimal,
    /// USDC per day.
    pub theta: Decimal,
}

impl GreekSet {
    fn scaled(&self, by: Decimal) -> Option<Self> {
        Some(Self {
            delta: computed(self.delta.checked_mul(by)?),
            gamma: computed(self.gamma.checked_mul(by)?),
            vega: computed(self.vega.checked_mul(by)?),
            theta: computed(self.theta.checked_mul(by)?),
        })
    }

    fn add(&self, o: &Self) -> Option<Self> {
        Some(Self {
            delta: self.delta.checked_add(o.delta)?,
            gamma: self.gamma.checked_add(o.gamma)?,
            vega: self.vega.checked_add(o.vega)?,
            theta: self.theta.checked_add(o.theta)?,
        })
    }
}

/// An option's Greeks at its last mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitGreeks {
    /// The mark priced.
    pub mark: Decimal,
    /// The mark's instant.
    pub t: SimTime,
    /// The forward published with it.
    pub forward: Decimal,
    /// The volatility that prices the mark; `None` for the intrinsic limit.
    pub iv: Option<Decimal>,
    /// Per unit of the underlying.
    pub unit: GreekSet,
}

/// An option position's Greeks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionGreeks {
    /// The forward used.
    pub forward: Decimal,
    /// The implied volatility used; `None` for the intrinsic limit.
    pub iv: Option<Decimal>,
    /// Per unit of the underlying.
    pub unit: GreekSet,
    /// Per position: per unit times lots times `lot` times `contractSize`.
    pub position: GreekSet,
}

/// An option's last mark instant and the forward published with it: what
/// its Greeks are priced at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkForward {
    /// The mark's instant.
    pub t: SimTime,
    /// The forward of the option's expiry at that mark.
    pub forward: Decimal,
}

/// The lots of a hedged account's legs in one derivative (ADR 0028), as the
/// reports follow them: the ledger's [`Legs`](xynthex_core::ledger::Legs)
/// with no cash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LegLots {
    /// The long leg: never negative.
    pub long: i64,
    /// The short leg: never positive.
    pub short: i64,
}

impl LegLots {
    /// The lots of leg `side`, signed.
    #[must_use]
    pub const fn leg(&self, side: PositionSide) -> i64 {
        match side {
            PositionSide::Long => self.long,
            PositionSide::Short => self.short,
        }
    }

    /// The net position.
    #[must_use]
    pub const fn net(&self) -> i64 {
        self.long.saturating_add(self.short)
    }

    /// True if neither leg is open.
    #[must_use]
    pub const fn is_flat(&self) -> bool {
        self.long == 0 && self.short == 0
    }

    /// Books a fill of `lots`, a buy or a sell, on the leg its order names
    /// or, for the core's own order, on the leg it closes; what a close has
    /// over its leg goes to the other one, as in the ledger.
    pub fn apply_fill(&mut self, leg: Option<PositionSide>, buy: bool, lots: u64) {
        let lots = i64::try_from(lots).unwrap_or(i64::MAX);
        let named = leg.unwrap_or(PositionSide::closing(buy));
        let on_named = if named.closed_by(buy) {
            lots.min(self.leg(named).saturating_abs())
        } else {
            lots
        };
        for (side, n) in [(named, on_named), (named.opposite(), lots - on_named)] {
            let at = match side {
                PositionSide::Long => &mut self.long,
                PositionSide::Short => &mut self.short,
            };
            *at = if buy {
                at.saturating_add(n)
            } else {
                at.saturating_sub(n)
            };
        }
    }

    /// Books an auto-deleveraging close that leaves the net position at
    /// `net`: it closes the leg of the net side.
    pub const fn apply_adl(&mut self, net: i64) {
        if self.net() > 0 {
            self.long = net.saturating_sub(self.short);
        } else {
            self.short = net.saturating_sub(self.long);
        }
    }
}

/// One position's economics in a held collateral view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionEconomics {
    /// The instrument.
    pub instrument: InstrumentId,
    /// The leg the row is of, for a derivative of a hedged account (ADR
    /// 0028); `None` for a net position.
    pub leg: Option<PositionSide>,
    /// Its underlying, for the account's totals.
    pub underlying: AssetCode,
    /// The ledger's position and counters (ECON 10.3).
    pub position: Position,
    /// `basis / (Q * lot * contractSize)`, in quote per unit of the
    /// underlying (premium per unit for an option).
    pub entry_price: Option<Decimal>,
    /// The instrument's last mark, if any.
    pub mark: Option<Decimal>,
    /// The unrealised PnL at that mark, cash quanta (ECON 10.3).
    pub upnl: Option<i128>,
    /// For an option, the instant and forward of that mark, for
    /// [`greeks_of`]; `None` for any other kind or with no such mark.
    pub forward: Option<MarkForward>,
}

/// An underlying's Greeks summed over the account's positions on it:
/// the option positions' and the linear positions' delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnderlyingGreeks {
    /// The underlying.
    pub underlying: AssetCode,
    /// The sum of the positions' Greeks.
    pub total: GreekSet,
}

fn computed(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(
        COMPUTED_DP,
        rust_decimal::RoundingStrategy::MidpointNearestEven,
    )
    .normalize()
}

/// Units of the underlying per lot: `lot * contractSize`.
fn size(spec: &ValidatedSpec) -> Option<Decimal> {
    let s = spec.spec();
    s.lot.checked_mul(s.contract_size)
}

/// The average entry price of `pos`, `None` when flat.
#[must_use]
pub fn entry_price(pos: &Position, spec: &ValidatedSpec) -> Option<Decimal> {
    if pos.q == 0 {
        return None;
    }
    let dp = spec.cash_quantum().dp();
    let cash = Decimal::try_from_i128_with_scale(pos.basis, dp).ok()?;
    let units = Decimal::from(pos.q).checked_mul(size(spec)?)?;
    Some(computed(cash.checked_div(units)?))
}

/// The Greeks per unit of option `spec` at its mark `mark` of instant `t`
/// with the forward `forward` published with it; `None` for another kind.
#[must_use]
pub fn unit_greeks(
    spec: &ValidatedSpec,
    mark: Decimal,
    t: SimTime,
    forward: Decimal,
) -> Option<UnitGreeks> {
    let s = spec.spec();
    let InstrumentKind::Option { strike, right } = s.kind else {
        return None;
    };
    let expiry = s.dated?.expiry;
    let call = right == OptionRight::Call;
    let k = Decimal::from(strike);
    let tau = expiry
        .since(t)
        .and_then(|ns| Decimal::from(ns.0).checked_div(Decimal::from(NS_PER_YEAR)))
        .unwrap_or(Decimal::ZERO);
    let iv = implied_vol(call, forward, k, tau, mark);
    let raw = iv.and_then(|sigma| greeks_decimal(call, forward, k, sigma, tau).ok());
    let unit = match raw {
        Some([delta, gamma, vega, theta]) => GreekSet {
            delta: computed(delta),
            gamma: computed(gamma),
            vega: computed(vega.checked_div(Decimal::ONE_HUNDRED)?),
            theta: computed(theta.checked_div(Decimal::from(365))?),
        },
        None => GreekSet {
            delta: match (call, forward.cmp(&k)) {
                (true, std::cmp::Ordering::Greater) => Decimal::ONE,
                (false, std::cmp::Ordering::Less) => Decimal::NEGATIVE_ONE,
                _ => Decimal::ZERO,
            },
            ..GreekSet::default()
        },
    };
    Some(UnitGreeks {
        mark,
        t,
        forward,
        iv: raw.and(iv).map(computed),
        unit,
    })
}

/// The volatility at which the undiscounted Black-76 of `(forward, k, tau)`
/// prices `mark`, inverted on the out of the money side through parity
/// (`c - p = F - K`); `None` when none does.
fn implied_vol(
    call: bool,
    forward: Decimal,
    k: Decimal,
    tau: Decimal,
    mark: Decimal,
) -> Option<Decimal> {
    if tau <= Decimal::ZERO || forward <= Decimal::ZERO {
        return None;
    }
    let otm_call = forward <= k;
    let (right, target) = match (call, otm_call) {
        (true, true) => (Right::Call, mark),
        (false, false) => (Right::Put, mark),
        // An in the money call: its put is `c - (F - K)`.
        (true, false) => (Right::Put, mark.checked_sub(forward.checked_sub(k)?)?),
        // An in the money put: its call is `p + (F - K)`.
        (false, true) => (Right::Call, mark.checked_add(forward.checked_sub(k)?)?),
    };
    if target <= Decimal::ZERO {
        return None;
    }
    implied(
        right,
        forward,
        k,
        tau,
        target,
        Decimal::from(SIGMA_MAX),
        IvParams::default(),
    )
    .ok()
}

/// One position's economics from its ledger position (a leg's, with
/// `leg`), spec, last mark and, for an option, that mark's instant and
/// forward.
#[must_use]
pub fn economics_of(
    instrument: InstrumentId,
    leg: Option<PositionSide>,
    pos: Position,
    spec: &ValidatedSpec,
    mark: Option<Decimal>,
    forward: Option<MarkForward>,
) -> PositionEconomics {
    let s = spec.spec();
    let upnl = mark.and_then(|m| upnl_of(&pos, s, m, spec.cash_quantum()).ok().map(|c| c.0));
    let option = matches!(s.kind, InstrumentKind::Option { .. });
    PositionEconomics {
        instrument,
        leg,
        underlying: s.underlying,
        position: pos,
        entry_price: entry_price(&pos, spec),
        mark,
        upnl,
        forward: forward.filter(|_| option && mark.is_some()),
    }
}

/// The Greeks of option position `e` (of `spec`) at its mark: per unit and
/// per position. `None` for any other kind or with no mark and forward.
/// Priced on each call: nothing caches them.
#[must_use]
pub fn greeks_of(e: &PositionEconomics, spec: &ValidatedSpec) -> Option<OptionGreeks> {
    let mark = e.mark?;
    let f = e.forward?;
    let u = unit_greeks(spec, mark, f.t, f.forward)?;
    let by = Decimal::from(e.position.q).checked_mul(size(spec)?)?;
    Some(OptionGreeks {
        forward: u.forward,
        iv: u.iv,
        unit: u.unit,
        position: u.unit.scaled(by)?,
    })
}

/// The Greeks of linear position `e` (of `spec`: spot, future or
/// perpetual): `delta` its size `lots * lot * contractSize` in units of the
/// underlying, the others 0. `None` for an option, whose Greeks are
/// [`greeks_of`]'s.
#[must_use]
pub fn linear_greeks(e: &PositionEconomics, spec: &ValidatedSpec) -> Option<GreekSet> {
    if matches!(spec.spec().kind, InstrumentKind::Option { .. }) {
        return None;
    }
    let delta = Decimal::from(e.position.q).checked_mul(size(spec)?)?;
    Some(GreekSet {
        delta: computed(delta),
        ..GreekSet::default()
    })
}

/// The position Greeks `(underlying, greeks)` summed per underlying, in
/// underlying order: an option's [`OptionGreeks::position`] and a linear
/// position's [`linear_greeks`]. An underlying with none is left out.
#[must_use]
pub fn totals(positions: impl IntoIterator<Item = (AssetCode, GreekSet)>) -> Vec<UnderlyingGreeks> {
    let mut by: BTreeMap<AssetCode, GreekSet> = BTreeMap::new();
    for (underlying, g) in positions {
        let sum = by.entry(underlying).or_default();
        if let Some(next) = sum.add(&g) {
            *sum = next;
        }
    }
    by.into_iter()
        .map(|(underlying, total)| UnderlyingGreeks { underlying, total })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reports' lots follow the ledger's legs, a close larger than its
    /// leg and an ADL close included.
    #[test]
    fn leg_lots_follow_the_ledger() {
        use xynthex_core::ledger::{Legs, Side};
        use xynthex_types::Ticks;
        let spec = option(OptionRight::Call, 100, SimTime(DAY));
        let (mut legs, mut lots) = (Legs::default(), LegLots::default());
        for (leg, buy, n) in [
            (Some(PositionSide::Long), true, 5),
            (Some(PositionSide::Short), false, 3),
            (Some(PositionSide::Long), false, 2),
            (Some(PositionSide::Short), true, 4),
            (None, false, 6),
            (None, true, 1),
        ] {
            let side = if buy { Side::Buy } else { Side::Sell };
            legs.apply_fill(leg, side, Ticks(100), Lots(n), 0, &spec)
                .unwrap();
            lots.apply_fill(leg, buy, n);
            assert_eq!((lots.long, lots.short), (legs.long.q, legs.short.q));
        }
        assert_eq!((lots.long, lots.short, lots.net()), (0, -1, -1));
        lots.apply_fill(Some(PositionSide::Long), true, 4);
        legs.apply_fill(
            Some(PositionSide::Long),
            Side::Buy,
            Ticks(100),
            Lots(4),
            0,
            &spec,
        )
        .unwrap();
        legs.apply_adl(3, 2, 0).unwrap();
        lots.apply_adl(1);
        assert_eq!((lots.long, lots.short), (legs.long.q, legs.short.q));
        assert_eq!((lots.long, lots.short), (2, -1));
    }

    use xynthex_types::{
        CashQuantum, DatedTerms, FeeScheduleId, InstrumentSpec, Lots, SimDuration,
    };

    const DAY: u64 = 86_400_000_000_000;

    fn d(v: &str) -> Decimal {
        v.parse().unwrap()
    }

    fn option(right: OptionRight, strike: u64, expiry: SimTime) -> ValidatedSpec {
        let mut spec = InstrumentSpec {
            id: InstrumentId(9),
            symbol: String::new(),
            kind: InstrumentKind::Option { strike, right },
            underlying: AssetCode::new("XYZ").unwrap(),
            quote: AssetCode::new("USDC").unwrap(),
            settlement: AssetCode::new("USDC").unwrap(),
            contract_size: d("1"),
            tick: d("0.01"),
            lot: d("0.1"),
            min_qty: Lots(1),
            max_qty: Lots(1_000_000),
            fee_schedule: FeeScheduleId(1),
            dated: Some(DatedTerms {
                expiry,
                listing_time: SimTime(0),
                settlement_window: SimDuration(DAY),
                date_key: None,
            }),
        };
        spec.symbol = spec.canonical_symbol().unwrap();
        spec.validate(CashQuantum::MICRO).unwrap()
    }

    /// ADR 0024, the pinned case: a call at the money, 0.25 years out,
    /// marked at its undiscounted Black-76 price at 80 percent. The IV
    /// recovered is 0.8 and the Greeks are `b76`'s at 0.8 in the published
    /// units; 30 lots of 0.1 scale them by 3.
    #[test]
    fn an_option_is_priced_with_b76_at_its_forward_and_mark() {
        let expiry = SimTime(DAY * 365 / 4);
        let spec = option(OptionRight::Call, 100, expiry);
        let (call, _) =
            xynthex_kernels::b76::prices(d("100"), d("100"), d("0.8"), d("0.25")).unwrap();
        let u = unit_greeks(&spec, call, SimTime(0), d("100")).unwrap();
        let iv = u.iv.unwrap();
        assert!((iv - d("0.8")).abs() < d("0.000000001"), "{iv}");
        let [delta, gamma, vega, theta] =
            greeks_decimal(true, d("100"), d("100"), iv, d("0.25")).unwrap();
        assert_eq!(u.unit.delta, computed(delta));
        assert_eq!(u.unit.gamma, computed(gamma));
        assert_eq!(u.unit.vega, computed(vega / Decimal::ONE_HUNDRED));
        assert_eq!(u.unit.theta, computed(theta / Decimal::from(365)));
        // d1 = 0.2: delta N(0.2), gamma phi(0.2) / 40, vega 50 phi(0.2)
        // per point, theta -40 phi(0.2) / 365 per day.
        let near = |got: Decimal, want: &str| (got - d(want)).abs() < d("0.000000001");
        assert!(near(u.unit.delta, "0.579259709439"), "{}", u.unit.delta);
        assert!(near(u.unit.gamma, "0.009776067349"), "{}", u.unit.gamma);
        assert!(near(u.unit.vega, "0.195521346988"), "{}", u.unit.vega);
        assert!(near(u.unit.theta, "-0.085707987721"), "{}", u.unit.theta);
        let pos = Position {
            q: 30,
            basis: 3 * 15_000_000,
            ..Position::default()
        };
        let forward = MarkForward {
            t: SimTime(0),
            forward: d("100"),
        };
        let e = economics_of(InstrumentId(9), None, pos, &spec, Some(call), Some(forward));
        let g = greeks_of(&e, &spec).unwrap();
        assert_eq!(g.unit, u.unit);
        assert_eq!(g.position.delta, computed(u.unit.delta * d("3")));
        assert_eq!(g.position.vega, computed(u.unit.vega * d("3")));
        assert_eq!(e.entry_price, Some(d("15")), "45 USDC for 3 units");
        assert_eq!(
            totals([(e.underlying, g.position), (e.underlying, g.position)])[0]
                .total
                .delta,
            g.position.delta * d("2")
        );
    }

    /// An in the money put is inverted through its call and gets the same
    /// volatility; a mark below the model's intrinsic value gets the
    /// intrinsic limit with no IV.
    #[test]
    fn parity_and_the_intrinsic_limit() {
        let expiry = SimTime(DAY * 365 / 4);
        let spec = option(OptionRight::Put, 130, expiry);
        let (_, put) =
            xynthex_kernels::b76::prices(d("100"), d("130"), d("0.6"), d("0.25")).unwrap();
        let u = unit_greeks(&spec, put, SimTime(0), d("100")).unwrap();
        assert!((u.iv.unwrap() - d("0.6")).abs() < d("0.000001"));
        assert!(u.unit.delta < Decimal::ZERO);
        let low = unit_greeks(&spec, d("29"), SimTime(0), d("100")).unwrap();
        assert_eq!(low.iv, None);
        assert_eq!(
            low.unit,
            GreekSet {
                delta: Decimal::NEGATIVE_ONE,
                ..GreekSet::default()
            }
        );
        let expired = unit_greeks(&spec, d("30"), expiry, d("100")).unwrap();
        assert_eq!(expired.iv, None);
    }

    /// QA 35 N4: the totals per underlying are the portfolio's. A
    /// perpetual long 2 units, a future long 1, a call long 1 and a put
    /// short 1 on XYZ: the delta is 3 plus the options' deltas, the other
    /// Greeks the options' alone.
    #[test]
    fn totals_add_the_linear_positions_delta() {
        let expiry = SimTime(DAY * 365 / 4);
        let linear = |kind: InstrumentKind| {
            let mut s = option(OptionRight::Call, 100, expiry).spec().clone();
            s.kind = kind;
            if kind == InstrumentKind::Perpetual {
                s.dated = None;
            }
            s.symbol = s.canonical_symbol().unwrap();
            s.validate(CashQuantum::MICRO).unwrap()
        };
        let perp = linear(InstrumentKind::Perpetual);
        let future = linear(InstrumentKind::Future);
        let call = option(OptionRight::Call, 100, expiry);
        let put = option(OptionRight::Put, 100, expiry);
        let (c, p) = xynthex_kernels::b76::prices(d("100"), d("100"), d("0.8"), d("0.25")).unwrap();
        let forward = Some(MarkForward {
            t: SimTime(0),
            forward: d("100"),
        });
        let pos = |q| Position {
            q,
            ..Position::default()
        };
        // Lots of 0.1: 20 lots are 2 units.
        let ep = economics_of(InstrumentId(1), None, pos(20), &perp, Some(d("100")), None);
        let ef = economics_of(
            InstrumentId(2),
            None,
            pos(10),
            &future,
            Some(d("100")),
            None,
        );
        let ec = economics_of(InstrumentId(3), None, pos(10), &call, Some(c), forward);
        let eq = economics_of(InstrumentId(4), None, pos(-10), &put, Some(p), forward);
        assert_eq!(linear_greeks(&ep, &perp).unwrap().delta, d("2"));
        assert_eq!(
            linear_greeks(&ef, &future).unwrap(),
            GreekSet {
                delta: d("1"),
                ..GreekSet::default()
            }
        );
        assert!(linear_greeks(&ec, &call).is_none());
        let gc = greeks_of(&ec, &call).unwrap().position;
        let gp = greeks_of(&eq, &put).unwrap().position;
        let t = totals([
            (ep.underlying, linear_greeks(&ep, &perp).unwrap()),
            (ef.underlying, linear_greeks(&ef, &future).unwrap()),
            (ec.underlying, gc),
            (eq.underlying, gp),
        ]);
        assert_eq!(t.len(), 1);
        // A long call and a short put at one strike: delta 1 synthetic.
        assert_eq!(t[0].total.delta, d("3") + gc.delta + gp.delta);
        assert!(
            (t[0].total.delta - d("4")).abs() < d("0.000000001"),
            "{t:?}"
        );
        assert_eq!(t[0].total.gamma, gc.gamma + gp.gamma);
        assert_eq!(t[0].total.vega, gc.vega + gp.vega);
    }
}
