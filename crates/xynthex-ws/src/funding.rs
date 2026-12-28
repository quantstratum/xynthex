//! The predicted funding of a perpetual (`docs/design/gateway.md` 13.8.2;
//! QA item 10).
//!
//! A funding record exists only at a funding instant, every `H` (8 h by
//! default), so a run shorter than `H` never publishes one and a client has
//! no rate to show. The edge adds to a perpetual's `mark` the rate the next
//! funding event would publish if the premium of the released view held
//! until then: one premium sample (ECON 15.1) from the view's book at the
//! impact quantity and its last index, put through the venue's rate
//! (ECON 15.2, [`xynthex_core::funding::rate_of`]), with the instant of
//! that event. It reads only the released view, so every connection at
//! the same release computes the same value; nothing here reaches the hub,
//! a record or a hash, and SBE and FIX are unchanged.

use xynthex_core::funding::{FundingParams, premium_sample, rate_of};
use xynthex_core::orders::Side;
use xynthex_gateway::feeds::InstrumentView;
use xynthex_types::{Decimal, InstrumentKind, Lots, SimTime};

use crate::wire::{Digits, PredictedFunding};

/// Decimals of a published premium estimate, as a rate's (ECON 2.1).
const PREMIUM_DECIMALS: u32 = 10;

/// The run's funding terms, as its venue uses them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FundingTerms {
    /// The venue's funding parameters (ECON 15).
    pub params: FundingParams,
    /// The run's first funding instant; the next ones follow every
    /// `params.interval` from it, or on the epoch grid of the interval
    /// with `grid`.
    pub first: SimTime,
    /// The funding instants after `first` are the multiples of the
    /// interval (ECON 15.3), as a run that funds on the epoch grid pays
    /// them; `first` itself may be off it, one second into a run that
    /// starts on a grid instant (QA item 58).
    pub grid: bool,
}

impl FundingTerms {
    /// The first funding instant after `t`: `first`, or the next one on its
    /// grid of `H` (the epoch grid with `grid`). `None` past the clock.
    #[must_use]
    pub fn next_after(&self, t: SimTime) -> Option<SimTime> {
        let h = self.params.interval.0;
        if h == 0 {
            return None;
        }
        if t < self.first {
            return Some(self.first);
        }
        if self.grid {
            return (t.0 / h)
                .checked_add(1)
                .and_then(|n| n.checked_mul(h))
                .map(SimTime);
        }
        let n = (t.0 - self.first.0) / h + 1;
        n.checked_mul(h)
            .and_then(|d| self.first.0.checked_add(d))
            .map(SimTime)
    }

    /// The predicted funding of `view` at a release at `t` with the last
    /// index `index`: `None` unless `view` is a perpetual. A book without
    /// the impact depth on a side, or no positive index yet, gives no valid
    /// sample, so the premium is 0 and the rate the interest's, as a
    /// funding interval with no valid sample (ECON 15.1): a perpetual
    /// always has a prediction.
    #[must_use]
    pub fn predict(
        &self,
        view: &InstrumentView,
        index: Option<Decimal>,
        t: SimTime,
    ) -> Option<PredictedFunding> {
        let spec = view.spec.spec();
        if spec.kind != InstrumentKind::Perpetual {
            return None;
        }
        let qty = self.params.impact_qty;
        let impact =
            |side| impact_price(view, side, qty).and_then(|ticks| ticks.checked_mul(spec.tick));
        let premium = match (
            impact(Side::Sell),
            impact(Side::Buy),
            index.filter(|i| *i > Decimal::ZERO),
        ) {
            (Some(ibp), Some(iap), Some(index)) => premium_sample(ibp, iap, index).ok()?,
            _ => Decimal::ZERO,
        };
        let (interest, rate) = rate_of(&self.params, premium).ok()?;
        Some(PredictedFunding {
            rate: rate.into(),
            // `round_dp` rounds half to even.
            premium: premium.round_dp(PREMIUM_DECIMALS).into(),
            interest: interest.into(),
            next_funding_t: Digits(self.next_after(t)?.0),
        })
    }
}

/// The impact price in ticks of a market order of `qty` lots on `side`
/// against the view's book (a sell takes the bids, best first; a buy the
/// asks): the average price of its fills, as the venue's
/// `Book::impact_ticks`. `None` when the book cannot fill it whole.
fn impact_price(view: &InstrumentView, side: Side, qty: Lots) -> Option<Decimal> {
    let take = match side {
        Side::Sell => Side::Buy,
        Side::Buy => Side::Sell,
    };
    let mut levels: Vec<(u128, u64)> = view
        .levels
        .iter()
        .filter(|((s, _), _)| *s == take)
        .map(|((_, price), lots)| (price.0, lots.0))
        .collect();
    // Best first: bids descending, asks ascending.
    if take == Side::Buy {
        levels.reverse();
    }
    let mut left = qty.0;
    let mut notional = 0_u128;
    for (price, lots) in levels {
        if left == 0 {
            break;
        }
        let filled = lots.min(left);
        left -= filled;
        notional = price
            .checked_mul(u128::from(filled))
            .and_then(|v| notional.checked_add(v))?;
    }
    if left > 0 || qty.0 == 0 {
        return None;
    }
    let total = u128::from(qty.0);
    let whole =
        Decimal::try_from_i128_with_scale(i128::try_from(notional / total).ok()?, 0).ok()?;
    let rest = Decimal::try_from_i128_with_scale(i128::try_from(notional % total).ok()?, 0).ok()?;
    rest.checked_div(Decimal::from(qty.0))
        .and_then(|f| whole.checked_add(f))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};
    use xynthex_core::router::InstrumentStatus;
    use xynthex_types::{
        AssetCode, CashQuantum, FeeScheduleId, InstrumentId, InstrumentSpec, SimDuration, Ticks,
    };

    const HOUR: u64 = 3_600_000_000_000;

    fn terms(r: Decimal) -> FundingTerms {
        FundingTerms {
            params: FundingParams {
                interval: SimDuration(8 * HOUR),
                premium_interval: SimDuration(60_000_000_000),
                impact_qty: Lots(10),
                r,
                q: Decimal::ZERO,
                c1: Decimal::new(5, 4),
                cap: Decimal::new(75, 4),
            },
            first: SimTime(100 * HOUR),
            grid: false,
        }
    }

    /// A perpetual at a 0.01 tick with `levels` (side, ticks, lots).
    fn perp(kind: InstrumentKind, levels: &[(Side, u128, u64)]) -> InstrumentView {
        let mut spec = InstrumentSpec {
            id: InstrumentId(6),
            symbol: String::new(),
            kind,
            underlying: AssetCode::new("XYZ").expect("code"),
            quote: AssetCode::new("USDC").expect("code"),
            settlement: AssetCode::new("USDC").expect("code"),
            contract_size: Decimal::ONE,
            tick: Decimal::new(1, 2),
            lot: Decimal::ONE,
            min_qty: Lots(1),
            max_qty: Lots(1_000),
            fee_schedule: FeeScheduleId(0),
            dated: None,
        };
        spec.symbol = spec.canonical_symbol().expect("symbol");
        InstrumentView {
            spec: spec.validate(CashQuantum::MICRO).expect("spec"),
            status: InstrumentStatus::Active,
            levels: levels
                .iter()
                .map(|(s, p, q)| ((*s, Ticks(*p)), Lots(*q)))
                .collect::<BTreeMap<_, _>>(),
            queues: BTreeMap::new(),
            mark: None,
            open_interest: None,
            funding: None,
            trades: VecDeque::new(),
            inst_seq: 0,
        }
    }

    /// 99.00 x 5 and 98.00 x 10 bid, 101.00 x 5 and 102.00 x 10 asked: the
    /// impact prices of 10 lots are 98.50 and 101.50.
    fn deep() -> InstrumentView {
        perp(
            InstrumentKind::Perpetual,
            &[
                (Side::Buy, 9_800, 10),
                (Side::Buy, 9_900, 5),
                (Side::Sell, 10_100, 5),
                (Side::Sell, 10_200, 10),
            ],
        )
    }

    #[test]
    fn the_next_funding_is_on_the_grid_of_h_from_the_first() {
        let f = terms(Decimal::ZERO);
        let h = 8 * HOUR;
        assert_eq!(f.next_after(SimTime(0)), Some(f.first));
        assert_eq!(f.next_after(SimTime(f.first.0 - 1)), Some(f.first));
        // At a funding instant its record is out: the next one is after it.
        assert_eq!(f.next_after(f.first), Some(SimTime(f.first.0 + h)));
        assert_eq!(
            f.next_after(SimTime(f.first.0 + 1)),
            Some(SimTime(f.first.0 + h))
        );
        assert_eq!(
            f.next_after(SimTime(f.first.0 + h)),
            Some(SimTime(f.first.0 + 2 * h))
        );
        assert_eq!(f.next_after(SimTime(u64::MAX)), None);
    }

    /// QA item 58: a run that starts on a grid instant pays it one second
    /// in; the next instants are the multiples of `H` again.
    #[test]
    fn on_the_grid_the_instants_after_the_first_are_multiples_of_h() {
        let h = 8 * HOUR;
        let f = FundingTerms {
            first: SimTime(96 * HOUR + 1_000_000_000),
            grid: true,
            ..terms(Decimal::ZERO)
        };
        assert_eq!(f.next_after(SimTime(96 * HOUR)), Some(f.first));
        assert_eq!(f.next_after(f.first), Some(SimTime(96 * HOUR + h)));
        assert_eq!(
            f.next_after(SimTime(96 * HOUR + h)),
            Some(SimTime(96 * HOUR + 2 * h))
        );
        assert_eq!(f.next_after(SimTime(u64::MAX)), None);
        // Counted from the first, the same terms would drift off the grid.
        let counted = FundingTerms { grid: false, ..f };
        assert_eq!(counted.next_after(f.first), Some(SimTime(f.first.0 + h)));
    }

    /// ECON 15.1 and 15.2 on the view: P = (98.50 - 98) / 98, the clamp of
    /// `i - P` at `c_1` binds, the cap does not.
    #[test]
    fn the_rate_of_a_premium_sample_of_the_view() {
        let f = terms(Decimal::ZERO);
        let p = f
            .predict(&deep(), Some(Decimal::from(98)), SimTime(5))
            .expect("a perpetual with an index");
        assert_eq!(p.premium.as_str(), "0.0051020408");
        assert_eq!(p.rate.as_str(), "0.0046020408");
        assert_eq!(p.interest.as_str(), "0");
        assert_eq!(p.next_funding_t, Digits(f.first.0));
        // The index between the impact prices: no premium, the interest.
        let f = terms(Decimal::new(5, 2));
        let p = f
            .predict(&deep(), Some(Decimal::from(100)), SimTime(5))
            .expect("estimate");
        assert_eq!(p.premium.as_str(), "0");
        assert_eq!(p.rate.as_str(), "0.0000456621");
        // Far above the index: capped at 0.75 %.
        let p = f
            .predict(&deep(), Some(Decimal::from(50)), SimTime(5))
            .expect("estimate");
        assert_eq!(p.rate.as_str(), "0.0075");
        let p = f
            .predict(&deep(), Some(Decimal::from(200)), SimTime(5))
            .expect("estimate");
        assert_eq!(p.rate.as_str(), "-0.0075");
    }

    /// A book without the impact depth gives no valid sample: the premium
    /// is 0 and the rate the interest's, never no value at all.
    #[test]
    fn a_thin_book_predicts_the_interest_rate() {
        let f = terms(Decimal::new(5, 2));
        for levels in [
            &[][..],
            &[(Side::Buy, 9_900, 5), (Side::Sell, 10_100, 50)][..],
        ] {
            let p = f
                .predict(
                    &perp(InstrumentKind::Perpetual, levels),
                    Some(Decimal::from(98)),
                    SimTime(5),
                )
                .expect("estimate");
            assert_eq!(p.premium.as_str(), "0");
            assert_eq!(p.rate.as_str(), "0.0000456621");
        }
    }

    /// Before the first index (a run's first marks) there is no valid
    /// sample either: the interest's rate. Only a perpetual has one.
    #[test]
    fn a_perpetual_without_an_index_predicts_the_interest_rate() {
        let f = terms(Decimal::new(5, 2));
        for index in [None, Some(Decimal::ZERO)] {
            let p = f.predict(&deep(), index, SimTime(5)).expect("estimate");
            assert_eq!(p.premium.as_str(), "0");
            assert_eq!(p.rate.as_str(), "0.0000456621");
        }
        let spot = perp(InstrumentKind::Spot, &[(Side::Buy, 9_900, 50)]);
        assert!(
            f.predict(&spot, Some(Decimal::from(98)), SimTime(5))
                .is_none()
        );
    }

    /// The impact price is the average of the fills, as the venue's.
    #[test]
    fn impact_prices_walk_the_book_best_first() {
        let v = deep();
        assert_eq!(
            impact_price(&v, Side::Sell, Lots(10)),
            Some(Decimal::from(9_850))
        );
        assert_eq!(
            impact_price(&v, Side::Buy, Lots(10)),
            Some(Decimal::from(10_150))
        );
        // 5 x 9900 + 1 x 9800 over 6 lots.
        assert_eq!(
            impact_price(&v, Side::Sell, Lots(6)),
            Some(Decimal::from(59_300) / Decimal::from(6))
        );
        assert_eq!(impact_price(&v, Side::Sell, Lots(16)), None);
        assert_eq!(impact_price(&v, Side::Buy, Lots(0)), None);
    }
}
