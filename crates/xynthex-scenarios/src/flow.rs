//! Which trades of a run move its index, and by how much (ADR 0017 sections
//! 2.2 and 2.3).

use std::collections::{BTreeMap, BTreeSet};

use xynthex_agents::linear_mm::LinearBook;
use xynthex_agents::signal_taker::Signal;
use xynthex_core::orders::Side;
use xynthex_core::outputs::{CoreOutput, Trade};
use xynthex_core::reference::MarkEvent;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::fundamental::Feedback;
use xynthex_types::{AccountId, Decimal, InstrumentId, Lots, TradeId, ValidatedSpec};

use crate::desks::option_delta;
use crate::rfull::{RFullConfig, linear_book, xyz_per_lot};
use crate::rm2::Out;
use crate::takers::SIGNAL_FIRST;

/// The options listed, each with its last mark, and the trend followers.
#[derive(Default)]
pub(crate) struct ByDelta {
    options: BTreeMap<InstrumentId, (ValidatedSpec, Option<MarkEvent>)>,
    followers: BTreeSet<AccountId>,
}

impl ByDelta {
    /// That of a run of `cfg`, if its impact reads it.
    pub(crate) fn of_run(cfg: &RFullConfig) -> Option<Self> {
        matches!(cfg.feedback, Feedback::LinearImpact(p) if p.instruments.by_delta()).then(|| {
            let signals = cfg.takers.iter().flat_map(|t| &t.signal);
            let ids = (SIGNAL_FIRST..).map(AccountId);
            let followers = ids
                .zip(signals)
                .filter(|(_, s)| s.signal == Signal::Momentum)
                .map(|(id, _)| id)
                .collect();
            Self {
                options: BTreeMap::new(),
                followers,
            }
        })
    }

    /// Keeps what it needs of the listings, the expiries and the marks.
    pub(crate) fn read(&mut self, outputs: &[Out]) {
        for o in outputs {
            match &o.0 {
                VenueOutput::Listed(spec, _, _) if linear_book(spec.spec().id).is_none() => {
                    self.options.insert(spec.spec().id, (spec.clone(), None));
                }
                VenueOutput::Mark(m) => {
                    if let Some((_, mark)) = self.options.get_mut(&m.instrument) {
                        *mark = Some(*m);
                    }
                }
                VenueOutput::Expiry(e) => {
                    for s in &e.settlements {
                        self.options.remove(&s.instrument);
                    }
                }
                _ => {}
            }
        }
    }

    /// `trade` of an option as the trade of spot with its delta: none
    /// without a mark, or under half a lot of spot.
    fn of(&self, trade: &Trade) -> Option<Trade> {
        let (spec, mark) = self.options.get(&trade.instrument)?;
        let s = spec.spec();
        let delta = option_delta(spec, mark.as_ref()?)?;
        let xyz = Decimal::from(trade.qty.0)
            .checked_mul(s.lot.checked_mul(s.contract_size)?)?
            .checked_mul(delta)?;
        let lots = xyz.checked_div(xyz_per_lot(LinearBook::Spot))?.round();
        let qty = u64::try_from(lots.abs()).ok().filter(|q| *q > 0)?;
        let side = trade.taker_side;
        Some(Trade {
            instrument: InstrumentId(0),
            taker_side: match (side, lots.is_sign_negative()) {
                (Side::Buy, false) | (Side::Sell, true) => Side::Buy,
                _ => Side::Sell,
            },
            qty: Lots(qty),
            ..*trade
        })
    }
}

/// The trades of an input between a maker of the run and somebody else, each on
/// the side of the other, who moves the maker's position whoever rested (ADR
/// 0017 section 2.2); with `by_delta`, an option as spot, and none of a trend
/// follower (section 2.3).
pub(crate) fn taken(
    outputs: &[Out],
    makes: impl Fn(AccountId) -> bool,
    by_delta: Option<&ByDelta>,
) -> Vec<Trade> {
    let knows = |a: &AccountId| by_delta.is_none_or(|d| !d.followers.contains(a));
    let mut others: BTreeMap<TradeId, Vec<(bool, Side)>> = BTreeMap::new();
    for o in outputs {
        if let VenueOutput::Core(CoreOutput::Fill(f)) = &o.0 {
            let others = others.entry(f.trade).or_default();
            if !makes(f.account) {
                others.push((knows(&f.account), f.side));
            }
        }
    }
    outputs
        .iter()
        .filter_map(|o| match &o.0 {
            VenueOutput::Core(CoreOutput::Trade(trade)) => {
                let [(true, side)] = others.get(&trade.id)?.as_slice() else {
                    return None;
                };
                let trade = Trade {
                    taker_side: *side,
                    ..*trade
                };
                match by_delta {
                    Some(d) if linear_book(trade.instrument).is_none() => d.of(&trade),
                    _ => Some(trade),
                }
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rfull::initial_options;
    use xynthex_agents::signal_taker::SignalConfig;
    use xynthex_core::outputs::{Fill, Liquidity};
    use xynthex_types::{ExecId, InstrumentKind, OptionRight, OrderId, Seq, SimDuration, Ticks};

    const MAKER: AccountId = AccountId(11);
    const OUTSIDER: AccountId = AccountId(90_000);

    fn follower() -> AccountId {
        AccountId(SIGNAL_FIRST)
    }

    /// The hosted market with a trend follower, then a mean reverting taker.
    fn cfg() -> RFullConfig {
        let mut cfg = RFullConfig::hosted_market(7, 60);
        let taker = |signal| SignalConfig {
            signal,
            instrument: crate::rfull::PERP,
            lookback: 5,
            threshold_bps: 5,
            cooldown: SimDuration(1_000_000_000),
            min_lots: Lots(1),
            max_lots: Lots(2),
            max_position: 20,
        };
        if let Some(t) = &mut cfg.takers {
            t.signal = vec![taker(Signal::Momentum), taker(Signal::MeanReversion)];
        }
        cfg
    }

    /// `buyer` takes `qty` lots `seller` rested.
    fn trade(instrument: InstrumentId, qty: u64, buyer: AccountId, seller: AccountId) -> Vec<Out> {
        let fill = |account, side, liquidity| {
            CoreOutput::Fill(Fill {
                exec: ExecId {
                    seq: Seq(1),
                    index: 0,
                },
                trade: TradeId(1),
                order: OrderId(1),
                account,
                instrument,
                side,
                liquidity,
                price: Ticks(1_000),
                qty: Lots(qty),
                leaves: Lots(0),
                fee: 0,
                leg: None,
            })
        };
        let all = [
            CoreOutput::Trade(Trade {
                id: TradeId(1),
                instrument,
                price: Ticks(1_000),
                qty: Lots(qty),
                taker_side: Side::Buy,
                maker: OrderId(1),
                taker: OrderId(2),
            }),
            fill(buyer, Side::Buy, Liquidity::Taker),
            fill(seller, Side::Sell, Liquidity::Maker),
        ];
        all.into_iter().map(|o| Out(VenueOutput::Core(o))).collect()
    }

    fn lots(outputs: &[Out], by_delta: Option<&ByDelta>) -> Option<(InstrumentId, Side, u64)> {
        let all = taken(outputs, |a| a == MAKER, by_delta);
        assert!(all.len() < 2);
        all.first().map(|t| (t.instrument, t.taker_side, t.qty.0))
    }

    /// Who trades with a maker counts, unless it follows the index; the one
    /// that goes against it counts (QA P77).
    #[test]
    fn a_trend_follower_does_not_move_the_index() {
        let d = ByDelta::of_run(&cfg()).expect("read by the delta");
        let perp = crate::rfull::PERP;
        let other = AccountId(SIGNAL_FIRST + 1);
        for who in [OUTSIDER, other] {
            let out = trade(perp, 7, who, MAKER);
            assert_eq!(lots(&out, Some(&d)), Some((perp, Side::Buy, 7)));
            let out = trade(perp, 7, MAKER, who);
            assert_eq!(lots(&out, Some(&d)), Some((perp, Side::Sell, 7)));
        }
        let out = trade(perp, 7, follower(), MAKER);
        assert_eq!(lots(&out, Some(&d)), None);
        // A run recorded before counts it.
        assert_eq!(lots(&out, None), Some((perp, Side::Buy, 7)));
        let out = trade(perp, 7, OUTSIDER, follower());
        assert_eq!(lots(&out, Some(&d)), None, "nor is there a maker");
    }

    /// An option counts as spot with its delta: a call bought buys, a put
    /// bought sells. Before its first mark, and after its expiry, nothing.
    #[test]
    fn an_option_counts_by_its_delta() {
        let cfg = cfg();
        let mut d = ByDelta::of_run(&cfg).expect("read by the delta");
        let listed = initial_options(&cfg);
        for right in [OptionRight::Call, OptionRight::Put] {
            // The one whose strike is nearest the index.
            let at = |s: &ValidatedSpec| match s.spec().kind {
                InstrumentKind::Option {
                    right: r, strike, ..
                } if r == right => Some((Decimal::from(strike) - cfg.fundamental.s0).abs()),
                _ => None,
            };
            let (spec, mark) = listed
                .iter()
                .filter(|(s, _)| at(s).is_some())
                .min_by_key(|(s, _)| at(s))
                .expect("an option");
            let id = spec.spec().id;
            let out = trade(id, 1_000, OUTSIDER, MAKER);
            d.options.insert(id, (spec.clone(), None));
            assert_eq!(lots(&out, Some(&d)), None);
            d.read(&[Out(VenueOutput::Mark(*mark))]);
            let (book, side, qty) = lots(&out, Some(&d)).expect("it counts");
            let bought = right == OptionRight::Call;
            assert_eq!(book, InstrumentId(0));
            assert_eq!(side, if bought { Side::Buy } else { Side::Sell });
            let xyz = Decimal::from(qty) * xyz_per_lot(LinearBook::Spot);
            let s = spec.spec();
            let whole = Decimal::from(1_000) * s.lot * s.contract_size;
            assert!(xyz > whole * Decimal::new(3, 1) && xyz < whole * Decimal::new(7, 1));
        }
    }
}
