//! The in process baseline agents of the reference benchmark (XM6-17b;
//! DES-BENCH 4 and 5): a market-maker-rs strategy from a release (ADR
//! 0011), driven by the slot rule of DES-BENCH 4.2 and mapped by the same
//! options mapping as the controlled agents ([`crate::options`]).
//!
//! A baseline sees only its delivered view (CORE 5.3, 5.5): its feed
//! replica, listings, index and venue marks, public trades and account
//! reports. Each decision it chooses one action of the options space:
//!
//! 1. **Hedge** when the hedge cap of DES-MARL 4.4 is at least `h_trig`
//!    and its previous decision was not a hedge.
//! 2. **Quote**, over the first `n_active` non empty option slots in
//!    rotation order `(k, e, right)`: first a `cancel` of the first window
//!    slot outside the active set that holds known orders; else a quote on
//!    the first eligible slot with no resting quote; else on the eligible
//!    slot whose resting quote is furthest from the strategy's price. An
//!    active slot where the strategy gives no side and the agent holds known
//!    orders is cancelled first (XM6-17c2).
//! 3. **Hold** when no slot is eligible.
//!
//! Strategy prices become offsets in ticks from the observed mid, rounded
//! away from the mid and clipped to the grid; sizes are rounded down to the
//! size grid, a side of size 0 is dropped, and the one size head of a quote
//! takes the smaller of the two sides (DES-BENCH 4.3 as built).
//!
//! Units (DES-BENCH 5.1 as built): offsets and spacings are declared in
//! ticks, sizes and positions in lots. market-maker-rs's grid spacing and
//! adaptive spreads are fractions of the reference price, and its
//! `max_adjustment` a factor, so each decision converts them from the
//! series tick and reference; the factor is the widest grid offset over
//! the base spread.

use crate::account::{PublicTrade, ViewReport};
use crate::options::{OptionsInfo, OptionsMappingConfig, OptionsView};
use crate::orders::mid_offset_price;
use market_maker_rs::rl::{Lane, OptionsAction, OptionsKind, hedge_cap_lots};
use market_maker_rs::strategy::adaptive_spread::{
    AdaptiveSpreadCalculator, AdaptiveSpreadConfig, OrderBookImbalance, TradeFlowImbalance,
};
use market_maker_rs::strategy::depth_based::DepthBasedOffering;
use market_maker_rs::strategy::grid::{GridConfig, GridSpacingType, GridStrategy, OrderSide};
use market_maker_rs::types::action::OptionStyle;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use xynthex_core::orders::Side;
use xynthex_driver::feed::Feed;
use xynthex_types::{AgentId, InstrumentId, SimDuration, SimTime, Ticks, ValidatedSpec};

/// The roster ids of DES-BENCH 5 this crate runs: exact `Decimal`
/// strategies only.
pub const ROSTER: [&str; 4] = ["none", "mm-grid", "mm-depth", "mm-adaptive"];

/// The active slots of the slot rule, fixed and not tuned (DES-BENCH 4.2).
pub const N_ACTIVE: u64 = 4;

/// A roster strategy with its parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Strategy {
    /// `hold` at every decision.
    None,
    /// `strategy::grid`, one level per side, arithmetic spacing.
    Grid {
        /// `grid_spacing`, in ticks.
        spacing_ticks: Decimal,
        /// `base_size`, in lots.
        base_size: Decimal,
        /// `max_position`, in lots.
        max_position: Decimal,
    },
    /// `strategy::depth_based`: one tick inside the level at `target_depth`
    /// (the deepest level of a shallower book).
    Depth {
        /// `target_depth`, in lots.
        target_depth: Decimal,
        /// `max_exposure`, in lots.
        max_exposure: Decimal,
    },
    /// `strategy::adaptive_spread` around the venue mark, the smallest grid
    /// size.
    Adaptive {
        /// `base_spread`, in ticks.
        base_spread_ticks: Decimal,
        /// `orderbook_sensitivity`.
        orderbook_sensitivity: Decimal,
        /// `tradeflow_sensitivity`.
        tradeflow_sensitivity: Decimal,
        /// `max_adjustment`, in ticks: the widest offset the spread may
        /// reach.
        max_adjustment_ticks: Decimal,
    },
}

/// A baseline: its strategy, `h_trig` and `n_active`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineSpec {
    /// The strategy.
    pub strategy: Strategy,
    /// The hedge trigger, in hedge lots.
    pub h_trig: u64,
    /// The active slots.
    pub n_active: u64,
}

fn param(params: &[(String, Decimal)], name: &str) -> Result<Decimal, String> {
    params
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| *v)
        .ok_or_else(|| format!("baseline parameter {name} missing"))
}

fn count(v: Decimal, name: &str) -> Result<u64, String> {
    if v.fract().is_zero() && v > Decimal::ZERO {
        v.to_u64().ok_or_else(|| format!("{name} out of range"))
    } else {
        Err(format!("{name} must be a positive integer, got {v}"))
    }
}

impl BaselineSpec {
    /// The baseline of a roster id and its parameters by name, as a run
    /// records them. Every name the strategy reads must be present and no
    /// other.
    ///
    /// # Errors
    ///
    /// An unknown roster id, a missing, extra or out of range parameter.
    pub fn from_params(roster: &str, params: &[(String, Decimal)]) -> Result<Self, String> {
        let p = |n| param(params, n);
        let (strategy, names): (Strategy, &[&str]) = match roster {
            "none" => (Strategy::None, &["n_active"]),
            "mm-grid" => (
                Strategy::Grid {
                    spacing_ticks: p("grid_spacing")?,
                    base_size: p("base_size")?,
                    max_position: p("max_position")?,
                },
                &[
                    "base_size",
                    "grid_spacing",
                    "h_trig",
                    "max_position",
                    "n_active",
                ],
            ),
            "mm-depth" => (
                Strategy::Depth {
                    target_depth: p("target_depth")?,
                    max_exposure: p("max_exposure")?,
                },
                &["h_trig", "max_exposure", "n_active", "target_depth"],
            ),
            "mm-adaptive" => (
                Strategy::Adaptive {
                    base_spread_ticks: p("base_spread")?,
                    orderbook_sensitivity: p("orderbook_sensitivity")?,
                    tradeflow_sensitivity: p("tradeflow_sensitivity")?,
                    max_adjustment_ticks: p("max_adjustment")?,
                },
                &[
                    "base_spread",
                    "h_trig",
                    "max_adjustment",
                    "n_active",
                    "orderbook_sensitivity",
                    "tradeflow_sensitivity",
                ],
            ),
            other => return Err(format!("unknown baseline {other}")),
        };
        let given: Vec<&str> = params.iter().map(|(n, _)| n.as_str()).collect();
        if given != names {
            return Err(format!(
                "baseline {roster}: parameters {given:?}, expected {names:?}"
            ));
        }
        let h_trig = if strategy == Strategy::None {
            u64::MAX
        } else {
            count(p("h_trig")?, "h_trig")?
        };
        let n_active = count(p("n_active")?, "n_active")?;
        if n_active != N_ACTIVE {
            return Err(format!(
                "n_active is fixed at {N_ACTIVE} (DES-BENCH 4.2), got {n_active}"
            ));
        }
        Ok(Self {
            strategy,
            h_trig,
            n_active,
        })
    }
}

/// One side of a strategy's quote: its price in quote per base (not yet on
/// the tick or the grid) and its size in lots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SideQuote {
    price: Decimal,
    lots: Decimal,
}

/// A quote mapped to the options grid: the offset and size indices of each
/// side present and the prices the mapping will send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mapped {
    bid: Option<(usize, usize, Ticks)>,
    ask: Option<(usize, usize, Ticks)>,
}

/// A baseline agent on one controlled slot.
#[derive(Debug, Clone)]
pub struct BaselineAgent {
    spec: BaselineSpec,
    mapping: OptionsMappingConfig,
    view: OptionsView,
    /// Public trades delivered since the previous decision.
    trades: Vec<PublicTrade>,
    last_hedge: bool,
    /// Public trades delivered in all.
    trades_seen: u64,
    /// Hedges chosen.
    hedges: u64,
    /// Market orders to send at the first decision (XM6-17d).
    initial: Vec<(InstrumentId, bool, u64)>,
}

impl BaselineAgent {
    /// A baseline of `spec` on `agent`'s slot, its mapping checked against
    /// the venue's listing at `t_0` and its calendar day.
    ///
    /// # Errors
    ///
    /// The mapping's refusal, as text.
    pub fn new(
        agent: AgentId,
        spec: BaselineSpec,
        mapping: OptionsMappingConfig,
        listing: &[ValidatedSpec],
        day: SimDuration,
    ) -> Result<Self, String> {
        mapping
            .check_venue(listing, day)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            spec,
            mapping,
            view: OptionsView::new(agent),
            trades: Vec::new(),
            last_hedge: false,
            trades_seen: 0,
            hedges: 0,
            initial: Vec::new(),
        })
    }

    /// The agent's view.
    #[must_use]
    pub const fn view(&self) -> &OptionsView {
        &self.view
    }

    /// With market orders sent at the first decision, before the slot rule:
    /// an initial position (XM6-17d).
    #[must_use]
    pub fn with_initial(mut self, initial: Vec<(InstrumentId, bool, u64)>) -> Self {
        self.initial = initial;
        self
    }

    /// The public trades delivered in all.
    #[must_use]
    pub const fn trades_seen(&self) -> u64 {
        self.trades_seen
    }

    /// The hedges chosen in all.
    #[must_use]
    pub const fn hedges(&self) -> u64 {
        self.hedges
    }

    /// Takes one delivered report.
    pub fn absorb(&mut self, report: &ViewReport) {
        if let ViewReport::Trades(t) = report {
            self.trades.extend(t.iter().copied());
            self.trades_seen = self
                .trades_seen
                .saturating_add(u64::try_from(t.len()).unwrap_or(u64::MAX));
        }
        self.view.absorb(report);
    }

    /// The decision at `t` on the delivered `feed`: the action of the slot
    /// rule, mapped to commands under `max_commands`.
    ///
    /// # Errors
    ///
    /// The mapping's or a strategy's error, as text.
    pub fn decide(
        &mut self,
        feed: &Feed,
        t: SimTime,
        max_commands: u64,
    ) -> Result<OptionsInfo, String> {
        let mut first = Vec::new();
        for (instrument, buy, lots) in std::mem::take(&mut self.initial) {
            first.push(xynthex_driver::agent::AgentCommand::New {
                instrument,
                side: if buy { Side::Buy } else { Side::Sell },
                qty: xynthex_types::Lots(lots),
                kind: xynthex_core::orders::OrderKind::Market,
                cl_ord_id: Some(self.view.reserve_cl_ord_id()),
            });
        }
        let action = self.choose(feed, t)?;
        self.last_hedge = action.kind == OptionsKind::Hedge;
        if self.last_hedge {
            self.hedges = self.hedges.saturating_add(1);
        }
        self.trades.clear();
        let room = max_commands.saturating_sub(u64::try_from(first.len()).unwrap_or(u64::MAX));
        let mut info = self.view.map(&self.mapping, feed, &action, t, room)?;
        first.append(&mut info.commands);
        info.commands = first;
        Ok(info)
    }

    fn hold() -> OptionsAction {
        OptionsAction::new(OptionsKind::Hold, Lane::Option(0), 0, 0, 0)
    }

    fn choose(&self, feed: &Feed, t: SimTime) -> Result<OptionsAction, String> {
        if self.spec.strategy == Strategy::None {
            return Ok(Self::hold());
        }
        let p = &self.mapping.profile;
        // 1. Hedge.
        if !self.last_hedge
            && let Some(net) = self.view.net_delta(&self.mapping, t)?
            && let Some(perp) = self.view.spec(self.mapping.hedge)
        {
            let lot = perp
                .spec()
                .contract_size
                .checked_mul(perp.spec().lot)
                .ok_or("hedge lot overflow")?;
            let cap = hedge_cap_lots(net, lot).map_err(|e| e.to_string())?;
            if cap >= self.spec.h_trig && cap > 0 {
                let size = p.sizes_lots.iter().rposition(|s| *s <= cap).unwrap_or(0);
                return Ok(OptionsAction::new(
                    OptionsKind::Hedge,
                    Lane::Hedge,
                    0,
                    0,
                    size,
                ));
            }
        }
        // 2. Quote: the rotation order of the non empty slots.
        let slots = self.view.slots(&self.mapping)?;
        let mut order: Vec<(usize, usize, usize, usize)> = slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_some())
            .filter_map(|(slot, _)| {
                let (e, k, style) = p.slot_ranks(slot)?;
                let right = usize::from(style == OptionStyle::Put);
                Some((k, e, right, slot))
            })
            .collect();
        order.sort_unstable();
        let n = usize::try_from(self.spec.n_active).unwrap_or(usize::MAX);
        let active: Vec<usize> = order.iter().take(n).map(|o| o.3).collect();
        // A window slot outside the active set with known orders: cancel.
        for (_, _, _, slot) in order.iter().skip(n) {
            if let Some(Some(i)) = slots.get(*slot)
                && !self.view.known_on(*i, None).is_empty()
            {
                return Ok(OptionsAction::new(
                    OptionsKind::Cancel,
                    Lane::Option(*slot),
                    0,
                    0,
                    0,
                ));
            }
        }
        let mut eligible: Vec<(usize, Mapped, bool, u128)> = Vec::new();
        for slot in active {
            let Some(Some(i)) = slots.get(slot) else {
                continue;
            };
            let Some(mapped) = self.mapped(feed, *i)? else {
                // The strategy gives no side: a slot that still holds known
                // orders cancels them (DES-BENCH 4.2, decided in XM6-17c2),
                // the first such slot in rotation order; not again while its
                // cancel awaits its outcome (XM6-17d).
                if !self.view.cancellable_on(*i).is_empty() {
                    return Ok(OptionsAction::new(
                        OptionsKind::Cancel,
                        Lane::Option(slot),
                        0,
                        0,
                        0,
                    ));
                }
                continue;
            };
            let resting = |side| {
                !self.view.known_on(*i, Some(side)).is_empty() || self.view.pending_on(*i, side) > 0
            };
            let has = resting(Side::Buy) || resting(Side::Sell);
            let distance = |side, now: Option<(usize, usize, Ticks)>| -> u128 {
                match (self.view.resting(*i, side), now) {
                    (Some(r), Some((_, _, c))) => r.0.abs_diff(c.0),
                    (None, None) => 0,
                    _ => u128::MAX,
                }
            };
            let far = distance(Side::Buy, mapped.bid).max(distance(Side::Sell, mapped.ask));
            eligible.push((slot, mapped, has, far));
        }
        let pick = eligible
            .iter()
            .find(|e| !e.2)
            .or_else(|| {
                // Furthest first; ties keep rotation order (the first).
                eligible
                    .iter()
                    .reduce(|best, e| if e.3 > best.3 { e } else { best })
            })
            .copied();
        let Some((slot, m, _, _)) = pick else {
            return Ok(Self::hold());
        };
        Ok(match (m.bid, m.ask) {
            (Some((b, bs, _)), Some((a, az, _))) => {
                OptionsAction::new(OptionsKind::Quote, Lane::Option(slot), b, a, bs.min(az))
            }
            (Some((b, bs, _)), None) => {
                OptionsAction::new(OptionsKind::BidOnly, Lane::Option(slot), b, 0, bs)
            }
            (None, Some((a, az, _))) => {
                OptionsAction::new(OptionsKind::AskOnly, Lane::Option(slot), 0, a, az)
            }
            (None, None) => Self::hold(),
        })
    }

    /// The strategy's quote for `instrument` mapped to the grid, `None`
    /// when the slot is declined (no mark, no two sided touch, both sides
    /// dropped).
    fn mapped(&self, feed: &Feed, instrument: InstrumentId) -> Result<Option<Mapped>, String> {
        let Some(spec) = self.view.spec(instrument) else {
            return Ok(None);
        };
        let tick = spec.spec().tick;
        let top = feed.top(instrument);
        let (Some((b, _)), Some((a, _))) = (top.bid, top.ask) else {
            return Ok(None);
        };
        let Some(reference) = self.view.mark(instrument) else {
            return Ok(None);
        };
        let (bid, ask) = self.quote(feed, instrument, reference, tick)?;
        let p = &self.mapping.profile;
        let mid2 = b.0.saturating_add(a.0);
        let (low, high) = (mid2 / 2, mid2.div_ceil(2));
        let size = |lots: Decimal| -> Option<usize> {
            p.sizes_lots.iter().rposition(|s| Decimal::from(*s) <= lots)
        };
        // The smallest grid offset at least `need` ticks from the mid: never
        // tighter than the strategy asked. A need past the widest offset
        // declines the side (DES-BENCH 4.3, decided in XM6-17c2): no clip.
        let offset = |grid: &[u16], need: u128| -> Option<usize> {
            grid.iter().position(|o| u128::from(*o) >= need)
        };
        let side = |q: Option<SideQuote>, s: Side| -> Option<(usize, usize, Ticks)> {
            let q = q?;
            let z = size(q.lots)?;
            // market-maker-rs multiplies the fraction it was given back by
            // the reference, which can leave 1.1399...9 for 1.14: snap to
            // 20 places, far below any tick, before the exact rounding.
            let price = q.price.round_dp(20);
            // The strategy's price on the series tick, away from the mid:
            // a bid down, an ask up, by exact products.
            let (grid, need) = match s {
                Side::Buy => (
                    &p.bid_offsets_ticks,
                    low.saturating_sub(floor_ticks(price, tick)?),
                ),
                Side::Sell => (
                    &p.ask_offsets_ticks,
                    ceil_ticks(price, tick)?.saturating_sub(high),
                ),
            };
            let o = offset(grid, need)?;
            let px = mid_offset_price(&top, s, *grid.get(o)?)?;
            Some((o, z, px))
        };
        let mapped = Mapped {
            bid: side(bid, Side::Buy),
            ask: side(ask, Side::Sell),
        };
        Ok((mapped.bid.is_some() || mapped.ask.is_some()).then_some(mapped))
    }

    /// The strategy's bid and ask for `instrument`, in quote per base and
    /// lots.
    fn quote(
        &self,
        feed: &Feed,
        instrument: InstrumentId,
        reference: Decimal,
        tick: Decimal,
    ) -> Result<(Option<SideQuote>, Option<SideQuote>), String> {
        let e = |e: market_maker_rs::types::error::MMError| e.to_string();
        let inventory = Decimal::from(self.view.lots(instrument));
        Ok(match &self.spec.strategy {
            Strategy::None => (None, None),
            Strategy::Grid {
                spacing_ticks,
                base_size,
                max_position,
            } => {
                if reference <= Decimal::ZERO {
                    return Ok((None, None));
                }
                let spacing = (*spacing_ticks * tick)
                    .checked_div(reference)
                    .ok_or("grid spacing")?;
                let cfg = GridConfig::new(1, spacing, *base_size, *max_position)
                    .map_err(e)?
                    .with_spacing_type(GridSpacingType::Arithmetic);
                let orders = GridStrategy::new(cfg)
                    .map_err(e)?
                    .generate_grid_with_inventory(reference, inventory)
                    .map_err(e)?;
                let pick = |s: OrderSide| {
                    orders.iter().find(|o| o.side == s).map(|o| SideQuote {
                        price: o.price,
                        lots: o.size,
                    })
                };
                (pick(OrderSide::Buy), pick(OrderSide::Sell))
            }
            Strategy::Depth {
                target_depth,
                max_exposure,
            } => {
                let d = DepthBasedOffering::new(*max_exposure, *target_depth);
                // The release's rule: one tick inside the level at which the
                // cumulative depth from the touch reaches `target_depth`
                // (`price_adjustment`); a shallower book joins its deepest
                // level. `tick_size` is the series tick (DES-BENCH 5.1).
                let at = |side: Side| -> Option<Decimal> {
                    let mut cum = Decimal::ZERO;
                    let mut at = None;
                    for (p, q) in feed.levels(instrument, side) {
                        // The book's depth without the agent's own resting
                        // size (DES-BENCH 5.1, decided in XM6-17c2): its own
                        // quote never sets the level it quotes inside.
                        let own = self.view.own_at(instrument, side, p);
                        let others = q.0.saturating_sub(own.0);
                        if others == 0 {
                            continue;
                        }
                        cum += Decimal::from(others);
                        at = Some(Decimal::from(p.0).checked_mul(tick)?);
                        if cum >= *target_depth {
                            break;
                        }
                    }
                    let adjust = d.price_adjustment(cum, tick, side == Side::Sell);
                    at?.checked_add(adjust)
                };
                let bid = at(Side::Buy).map(|price| -> Result<SideQuote, String> {
                    Ok(SideQuote {
                        price,
                        lots: d.calculate_bid_size(inventory).map_err(e)?,
                    })
                });
                let ask = at(Side::Sell).map(|price| -> Result<SideQuote, String> {
                    Ok(SideQuote {
                        price,
                        lots: d.calculate_ask_size(inventory).map_err(e)?,
                    })
                });
                (bid.transpose()?, ask.transpose()?)
            }
            Strategy::Adaptive {
                base_spread_ticks,
                orderbook_sensitivity,
                tradeflow_sensitivity,
                max_adjustment_ticks,
            } => {
                if reference <= Decimal::ZERO || base_spread_ticks.is_zero() {
                    return Ok((None, None));
                }
                // The full spread as a fraction of the reference: twice the
                // half spread in ticks.
                let base = (Decimal::TWO * *base_spread_ticks * tick)
                    .checked_div(reference)
                    .ok_or("base spread")?;
                let factor = (*max_adjustment_ticks / *base_spread_ticks).max(Decimal::ONE);
                let calc = AdaptiveSpreadCalculator::new(
                    AdaptiveSpreadConfig::new(
                        base,
                        factor,
                        *orderbook_sensitivity,
                        *tradeflow_sensitivity,
                    )
                    .map_err(e)?,
                );
                let depth = |side| {
                    feed.levels(instrument, side)
                        .iter()
                        .take(5)
                        .map(|(_, q)| Decimal::from(q.0))
                        .sum::<Decimal>()
                };
                let book = OrderBookImbalance::new(depth(Side::Buy), depth(Side::Sell), 5);
                let (buy, sell) = self
                    .trades
                    .iter()
                    .filter(|tr| tr.instrument == instrument)
                    .fold((Decimal::ZERO, Decimal::ZERO), |(b, s), tr| {
                        let q = Decimal::from(tr.qty.0);
                        match tr.taker_side {
                            Side::Buy => (b + q, s),
                            Side::Sell => (b, s + q),
                        }
                    });
                let flow = TradeFlowImbalance::new(buy, sell);
                let spread = calc.calculate_spread(&book, Some(&flow)).map_err(e)?;
                let lots = Decimal::from(
                    *self
                        .mapping
                        .profile
                        .sizes_lots
                        .first()
                        .ok_or("an empty size grid")?,
                );
                (
                    Some(SideQuote {
                        price: spread.bid_price(reference).map_err(e)?,
                        lots,
                    }),
                    Some(SideQuote {
                        price: spread.ask_price(reference).map_err(e)?,
                        lots,
                    }),
                )
            }
        })
    }
}

/// The largest whole number of ticks at or below `price`, by exact products
/// (as `hedge_cap_lots`): `n * tick <= price < (n + 1) * tick`.
fn floor_ticks(price: Decimal, tick: Decimal) -> Option<u128> {
    if tick <= Decimal::ZERO || price < Decimal::ZERO {
        return None;
    }
    let mut n = price.checked_div(tick)?.floor().to_u128()?;
    let at = |n: u128| Decimal::from(n).checked_mul(tick);
    while n > 0 && at(n).is_none_or(|v| v > price) {
        n -= 1;
    }
    while at(n.checked_add(1)?).is_some_and(|v| v <= price) {
        n += 1;
    }
    Some(n)
}

/// The smallest whole number of ticks at or above `price`, by exact
/// products.
fn ceil_ticks(price: Decimal, tick: Decimal) -> Option<u128> {
    let n = floor_ticks(price, tick)?;
    if Decimal::from(n).checked_mul(tick)? == price {
        Some(n)
    } else {
        n.checked_add(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{ceil_ticks, floor_ticks};
    use rust_decimal::Decimal;

    /// A price on a whole tick maps to that tick both ways; one off it maps
    /// away from it, whatever the quotient's last digit.
    #[test]
    fn tick_rounding_is_exact() {
        let tick = Decimal::new(3, 2);
        let on = Decimal::from(105) * tick;
        assert_eq!(floor_ticks(on, tick), Some(105));
        assert_eq!(ceil_ticks(on, tick), Some(105));
        let off = on + Decimal::new(1, 4);
        assert_eq!(floor_ticks(off, tick), Some(105));
        assert_eq!(ceil_ticks(off, tick), Some(106));
        // A third of a tick: the quotient does not terminate in Decimal.
        let third = Decimal::ONE / Decimal::from(3);
        assert_eq!(floor_ticks(Decimal::from(7) + third, third), Some(22));
    }
}
