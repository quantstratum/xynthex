//! How much an order may move the index, from the depth the makers of a run
//! declare (ADR 0017 section 2.2).
//!
//! Who buys `Q` XYZ in one sweep of every book pays `c(Q)` over the mark,
//! moves the index by `lambda * Q` and can sell `Q` back at `c(Q)` under the
//! new mark. So the round trip wins nothing only if `lambda * Q <= 2 c(Q)`, at
//! every `Q`: the deeper the books, the less the index may move.

use rust_decimal::RoundingStrategy;
use xynthex_driver::fundamental::{Feedback, FeedbackKinds};
use xynthex_types::Decimal;

use crate::rfull::{
    LIVE_IMPACT, MakerLayout, RFullConfig, extra_makers, linear_books, xyz_per_lot,
};

/// The share of the steepest impact the books allow that a new run takes.
/// The rest is for what the sum does not see: the skew of makers that hold
/// what they were sold, and the makers added while the run goes on.
pub const SHARE: Decimal = Decimal::from_parts(7, 0, 0, false, 1);
/// The share a run under way may reach with the makers added to it.
pub const MOST: Decimal = Decimal::from_parts(9, 0, 0, false, 1);
/// The tick of every linear book, in USDC.
const TICK: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// The levels a side of every maker of a linear book: how far from the mark,
/// as a fraction of it, and the XYZ there.
fn levels(cfg: &RFullConfig) -> Vec<(Decimal, Decimal)> {
    let Some(m) = &cfg.market else {
        return Vec::new();
    };
    let mut all = Vec::new();
    let mut add = |book, l: &MakerLayout| {
        for i in 0..l.levels {
            let i = u64::from(i);
            let far = Decimal::from(i.saturating_mul(l.step)) * TICK;
            let lots = l.size.0.saturating_add(i.saturating_mul(l.size_step));
            all.push((
                l.half_spread + far / cfg.fundamental.s0,
                Decimal::from(lots) * xyz_per_lot(book),
            ));
        }
    };
    for book in linear_books() {
        let base = MakerLayout {
            levels: m.linear_ladder.levels,
            step: m.linear_ladder.step,
            size: m.linear_size.of(book),
            half_spread: m.linear_half_spread,
            ..MakerLayout::EMPTY
        };
        add(book, &base);
    }
    for (_, book, l) in extra_makers(cfg) {
        add(book, &l);
    }
    for d in &cfg.desks {
        for book in d.books.linear_books() {
            if let Some(l) = d.linear.and_then(|l| l.layout(book)) {
                add(book, &l);
            }
        }
    }
    all
}

/// The steepest impact, in log return per XYZ, at which no sweep of the books
/// of `cfg` and back wins: the least of `2 c(Q) / Q`. Within a level that
/// ratio has no minimum, so the ends of the levels are enough. `None` without
/// a market profile.
#[must_use]
pub fn steepest(cfg: &RFullConfig) -> Option<Decimal> {
    let mut levels = levels(cfg);
    levels.sort_unstable();
    let (mut xyz, mut paid) = (Decimal::ZERO, Decimal::ZERO);
    let mut least: Option<Decimal> = None;
    for (away, size) in levels {
        xyz += size;
        paid += away * size;
        let here = (Decimal::TWO * paid).checked_div(xyz)?.checked_div(xyz)?;
        least = Some(least.map_or(here, |l| l.min(here)));
    }
    least
}

/// The impact of `cfg`, if its makers quote by it.
fn lambda(cfg: &RFullConfig) -> Option<Decimal> {
    match cfg.feedback {
        Feedback::LinearImpact(p) if p.instruments.by_makers() => Some(p.lambda),
        _ => None,
    }
}

/// Whether the books of `next` allow the impact the run of `cfg` has.
#[must_use]
pub fn allows(next: &RFullConfig, cfg: &RFullConfig) -> bool {
    lambda(cfg).is_none_or(|l| steepest(next).is_some_and(|s| l <= s * MOST))
}

/// `cfg` with the impact its books allow, at most that of [`LIVE_IMPACT`],
/// read from what the makers take and give. Unchanged without an impact.
#[must_use]
pub fn priced(mut cfg: RFullConfig) -> RFullConfig {
    let (Some(steepest), Feedback::LinearImpact(mut p)) = (steepest(&cfg), cfg.feedback) else {
        return cfg;
    };
    // The manifest keeps nine decimals, and zero is no impact parameter.
    let fits = (steepest * SHARE).round_dp_with_strategy(9, RoundingStrategy::ToZero);
    p.lambda = fits.clamp(Decimal::from_parts(1, 0, 0, false, 9), LIVE_IMPACT.lambda);
    p.instruments = p.instruments.with(FeedbackKinds::MAKERS);
    cfg.feedback = Feedback::LinearImpact(p);
    cfg
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rfull::{MakerSet, initial_listing, linear_book};
    use xynthex_types::{Lots, SimDuration};

    fn with_perpetual(makers: &[MakerLayout]) -> RFullConfig {
        let mut cfg = RFullConfig::hosted_market(7, 60);
        if let Some(m) = &mut cfg.market {
            m.linear_makers.perpetual = MakerSet::of(makers);
        }
        cfg
    }

    fn deep(size: u64) -> RFullConfig {
        let makers: Vec<MakerLayout> = (0..6)
            .map(|k| MakerLayout {
                levels: 10,
                step: 45,
                size: Lots(size),
                size_step: 0,
                half_spread: Decimal::new(55 + 10 * k, 6),
                skew: Decimal::new(1, 4),
                limit: 100_000,
                requote_move: Decimal::ZERO,
                refill: SimDuration(0),
                ..MakerLayout::EMPTY
            })
            .collect();
        with_perpetual(&makers)
    }

    fn of(cfg: &RFullConfig) -> Decimal {
        lambda(cfg).expect("an impact the makers quote by")
    }

    /// At the impact a run gets, a sweep of any size and back loses: checked
    /// against the cost summed XYZ by XYZ, not by level.
    #[test]
    fn no_sweep_of_the_declared_books_wins() {
        for cfg in [
            RFullConfig::hosted_market(7, 60),
            priced(deep(240)),
            priced(deep(2_400)),
        ] {
            let lambda = of(&cfg);
            let mut levels = levels(&cfg);
            levels.sort_unstable();
            let (mut xyz, mut paid) = (Decimal::ZERO, Decimal::ZERO);
            for (away, size) in levels {
                for _ in 0..4 {
                    let part = size / Decimal::from(4);
                    xyz += part;
                    paid += away * part;
                    assert!(lambda * xyz * xyz < Decimal::TWO * paid, "{xyz} XYZ");
                }
            }
        }
    }

    /// Deeper books, less impact, never more than the live one; what the
    /// manifest keeps is not above what was computed.
    #[test]
    fn the_impact_follows_the_depth() {
        let [factory, some, more] = [
            of(&RFullConfig::hosted_market(7, 60)),
            of(&priced(deep(240))),
            of(&priced(deep(2_400))),
        ];
        assert!(more < some && some < factory && factory < LIVE_IMPACT.lambda);
        assert!(more > Decimal::ZERO);
        for l in [factory, some, more] {
            assert!(l.normalize().scale() <= 9, "{l}");
        }
        let cfg = deep(2_400);
        assert!(of(&priced(cfg.clone())) <= steepest(&cfg).expect("books") * SHARE);
        let thin = RFullConfig {
            market: cfg.market.map(|m| crate::rfull::MarketProfile {
                linear_half_spread: Decimal::new(9, 2),
                linear_makers: crate::rfull::LinearMakers {
                    spot: MakerSet::of(&[]),
                    future: MakerSet::of(&[]),
                    perpetual: MakerSet::of(&[]),
                },
                ..m
            }),
            ..cfg
        };
        assert_eq!(of(&priced(thin)), LIVE_IMPACT.lambda);
    }

    /// A run takes a little more depth than it started with, not any.
    #[test]
    fn a_run_allows_some_more_depth() {
        let run = priced(deep(240));
        assert!(allows(&deep(240), &run));
        assert!(allows(&deep(270), &run));
        assert!(!allows(&deep(480), &run));
        // A run whose makers do not quote by the flow has no such limit.
        assert!(allows(&deep(480), &RFullConfig::live_market(7, 60)));
    }

    /// The tick the distances are read with is the one of every linear book.
    #[test]
    fn the_tick_is_the_listed_one() {
        let listed = initial_listing(&RFullConfig::hosted_market(7, 60));
        let linear = listed.iter().map(|(s, _)| s.spec());
        let ticks: Vec<Decimal> = linear
            .filter(|s| linear_book(s.id).is_some())
            .map(|s| s.tick)
            .collect();
        assert_eq!(ticks, vec![TICK; 7]);
    }
}
