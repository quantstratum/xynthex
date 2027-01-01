//! The market makers of several books of a run (ADR 0034): what each is
//! configured with, its rules, and the host side of
//! [`xynthex_agents::desk_mm::DeskMarketMaker`].
//!
//! The sizes and the limits of the linear books are in XYZ, not in lots: a
//! lot is 0.001 XYZ on the spot book, 0.01 on a future and 1 on the
//! perpetual, so one number of lots would rest a thousand times more on one
//! book than on another, and the delta they share is in XYZ. An option keeps
//! lots, 0.1 XYZ each, as its base maker.

use std::collections::BTreeMap;
use std::sync::Arc;

use xynthex_agents::desk_mm::{DeskEvent, DeskMarketMaker, HedgeBook, HedgeConfig};
use xynthex_agents::linear_mm::{LinearBook, LinearMarketMaker, LinearMmConfig};
use xynthex_agents::market_maker::{Ladder, Pass};
use xynthex_agents::options_mm::{OptionsMarketMaker, OptionsMmConfig};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::reference::MarkEvent;
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentSlot, ArrivalSink};
use xynthex_gateway::positions::unit_greeks;
use xynthex_types::{
    AccountId, AgentId, Decimal, InstrumentId, InstrumentKind, Lots, SimDuration, ValidatedSpec,
};

use crate::rfull::{MakerLayout, RFullConfig, linear_books, xyz_per_lot};

/// First desk's account and agent id: the `k`th is `DESK_FIRST + k`, above
/// every other agent of a run.
pub const DESK_FIRST: u32 = 11_001;
/// The most desks of a run.
pub const MAX_DESKS: usize = 8;
/// The most levels a side of a linear book of a desk. A desk rests them on
/// up to seven books, so fewer than a maker of one book.
pub const MAX_LEVELS: u32 = 20;
/// The largest inventory limit of a linear book and the largest limit of the
/// net delta, in XYZ.
pub const MAX_XYZ: Decimal = Decimal::from_parts(1_000, 0, 0, false, 0);
/// The largest inventory limit of a series, in lots: the base maker's.
pub const MAX_SERIES_LIMIT: u64 = 1_000;
/// The largest half spread and skew of the options, together.
const MAX_OPTION_REACH: Decimal = Decimal::from_parts(5, 0, 0, false, 1);
/// The options' requote interval: the marks come once a second, so a
/// shorter one would requote the same prices.
const REQUOTE: core::ops::RangeInclusive<u64> = 1_000_000_000..=60_000_000_000;
/// See [`DeskOptions::own_move`]. An option moves by many times the fraction
/// its underlying does, so a move of the index says too late when a tight
/// quote is past the mark (QA N240). At one half the mark stays inside the
/// quotes, with the other half left for what they lean. A constant, not a
/// setting: a higher one saves few orders and a lower one costs many.
pub const OWN_MOVE: Decimal = Decimal::from_parts(5, 0, 0, false, 1);
/// The least time between two hedges.
const GAP: core::ops::RangeInclusive<u64> = 1_000_000_000..=3_600_000_000_000;
/// The decimals of a delta as the desks read it. The volatility it is
/// computed from is a root found to a tolerance; past these digits it says
/// nothing.
const DELTA_DP: u32 = 6;
/// The XYZ of one lot of an option.
const OPTION_LOT: Decimal = Decimal::from_parts(1, 0, 0, false, 1);
/// The series of the listing at the start: eight chains of forty strikes, a
/// call and a put each.
const SERIES: u64 = 640;

/// The books a desk quotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeskBooks {
    /// The spot book.
    pub spot: bool,
    /// The perpetual.
    pub perpetual: bool,
    /// Each of the five futures.
    pub future: bool,
    /// Every option.
    pub option: bool,
}

impl DeskBooks {
    /// Whether it quotes a linear book.
    #[must_use]
    pub const fn linear(self) -> bool {
        self.spot || self.perpetual || self.future
    }

    /// The linear books, in the order of their base makers.
    pub fn linear_books(self) -> impl Iterator<Item = LinearBook> {
        linear_books().into_iter().filter(move |b| match b {
            LinearBook::Spot => self.spot,
            LinearBook::Perpetual => self.perpetual,
            LinearBook::Future { .. } => self.future,
        })
    }
}

/// How a desk quotes its linear books, all alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeskLinear {
    /// Resting levels a side.
    pub levels: u32,
    /// Ticks between two levels.
    pub step: u64,
    /// XYZ of each level.
    pub size: Decimal,
    /// Inventory limit of each book, in XYZ.
    pub limit: Decimal,
    /// Half spread, as a fraction of the mark.
    pub half_spread: Decimal,
    /// Skew at the delta limit, as a fraction of the mark.
    pub skew: Decimal,
    /// See [`MakerLayout::requote_move`].
    pub requote_move: Decimal,
    /// See [`MakerLayout::refill`].
    pub refill: SimDuration,
}

impl DeskLinear {
    /// Its ladder on `book`, in lots; `None` when a size is not whole lots
    /// there.
    #[must_use]
    pub fn layout(&self, book: LinearBook) -> Option<MakerLayout> {
        let lots = |xyz: Decimal| {
            let n = xyz.checked_div(xyz_per_lot(book))?.normalize();
            (n.scale() == 0).then(|| u64::try_from(n.mantissa()).ok())?
        };
        Some(MakerLayout {
            levels: self.levels,
            step: self.step,
            size: Lots(lots(self.size)?),
            size_step: 0,
            half_spread: self.half_spread,
            skew: self.skew,
            limit: lots(self.limit)?,
            requote_move: self.requote_move,
            refill: self.refill,
            fair_weight: Decimal::ZERO,
        })
    }
}

/// How a desk quotes the options: one level a side of every series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeskOptions {
    /// Lots of a quote.
    pub size: Lots,
    /// Half spread, as a fraction of the mark.
    pub half_spread: Decimal,
    /// Skew at the limits, as a fraction of the mark.
    pub skew: Decimal,
    /// Inventory limit of a series, in lots.
    pub limit: u64,
    /// The move of the index, as a fraction, that requotes every series.
    pub requote_move: Decimal,
    /// The longest time between two requotes.
    pub requote_interval: SimDuration,
    /// The move of the mark of a series, as a fraction of its half spread,
    /// that requotes the series alone: [`OWN_MOVE`] in every new run. `None`
    /// only in a run recorded before it (version 21).
    pub own_move: Option<Decimal>,
    /// Whether a series is requoted alone too when its mark is outside its
    /// resting quotes: in every new run with an own move. `false` only in a
    /// run recorded before it (versions 21 and 22).
    pub mark_inside: bool,
}

impl DeskOptions {
    const fn config(&self) -> OptionsMmConfig {
        OptionsMmConfig {
            size: self.size,
            half_spread: self.half_spread,
            skew: self.skew,
            limit: self.limit,
            requote_move: self.requote_move,
            requote_interval: self.requote_interval,
            floor_ticks: 1,
        }
    }
}

/// How a desk holds its net delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeskHedge {
    /// Where it hedges; `None` never does.
    pub book: Option<HedgeBook>,
    /// The net delta it lets stand, in XYZ.
    pub band: Decimal,
    /// The net delta its quotes stop at, in XYZ.
    pub limit: Decimal,
    /// The least time between two hedges.
    pub gap: SimDuration,
}

/// One market maker of several books.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeskLayout {
    /// The books it quotes.
    pub books: DeskBooks,
    /// Its linear books: there exactly when it quotes one.
    pub linear: Option<DeskLinear>,
    /// Its options: there exactly when it quotes them.
    pub options: Option<DeskOptions>,
    /// Its net delta.
    pub hedge: DeskHedge,
}

impl DeskLayout {
    /// The one of the hosted venue: on the options alone, five times tighter
    /// than the maker every run has, hedged in the nearest future (measured
    /// in ADR 0034).
    pub const LIVE_OPTIONS: Self = Self {
        books: DeskBooks {
            spot: false,
            perpetual: false,
            future: false,
            option: true,
        },
        linear: None,
        options: Some(DeskOptions {
            size: Lots(5),
            half_spread: Decimal::from_parts(4, 0, 0, false, 3),
            // As the half spread: at the limit of a series its mark is at the
            // edge of the quotes and not past it.
            skew: Decimal::from_parts(4, 0, 0, false, 3),
            limit: 25,
            requote_move: Decimal::from_parts(5, 0, 0, false, 4),
            requote_interval: SimDuration(5_000_000_000),
            own_move: Some(OWN_MOVE),
            mark_inside: true,
        }),
        hedge: DeskHedge {
            book: Some(HedgeBook::Future),
            band: Decimal::TWO,
            limit: Decimal::from_parts(50, 0, 0, false, 0),
            gap: SimDuration(1_000_000_000),
        },
    };

    /// Checks its own rules.
    ///
    /// # Errors
    ///
    /// What is wrong, in words.
    pub fn check(&self) -> Result<(), String> {
        let no = |why: &str| Err(why.to_owned());
        if !self.books.linear() && !self.books.option {
            return no("the books: at least one");
        }
        match (self.books.linear(), &self.linear) {
            (true, None) => return no("the linear books: their quoting is missing"),
            (false, Some(_)) => return no("the linear books: none is chosen to quote"),
            _ => {}
        }
        match (self.books.option, &self.options) {
            (true, None) => return no("the options: their quoting is missing"),
            (false, Some(_)) => return no("the options: they are not chosen to quote"),
            _ => {}
        }
        if let Some(l) = &self.linear {
            if !(1..=MAX_LEVELS).contains(&l.levels) {
                return Err(format!("the levels: from 1 to {MAX_LEVELS}"));
            }
            if l.size <= Decimal::ZERO || l.limit <= Decimal::ZERO || l.limit > MAX_XYZ {
                return Err(format!(
                    "the size and the inventory limit of a book: above 0, at most {MAX_XYZ} XYZ"
                ));
            }
            for book in self.books.linear_books() {
                let Some(layout) = l.layout(book) else {
                    return Err(format!(
                        "the size and the inventory limit of a book: whole lots of {} XYZ on {}",
                        xyz_per_lot(book).normalize(),
                        book_words(book),
                    ));
                };
                if !layout.valid() {
                    return no(
                        "the ladder: the inventory limit holds one whole side, the requote move \
                         is below the half spread, the refill is whole milliseconds up to 1 s, \
                         and the farthest level stays within 5% of the price",
                    );
                }
            }
        }
        if let Some(o) = &self.options {
            if o.limit > MAX_SERIES_LIMIT || o.config().validate().is_err() {
                return Err(format!(
                    "the options: a size from 1 lot, a limit a series from the size to \
                     {MAX_SERIES_LIMIT} lots, a half spread above 0, a skew not below 0 and a \
                     requote move above 0"
                ));
            }
            if o.half_spread + o.skew > MAX_OPTION_REACH || o.requote_move > MAX_OPTION_REACH {
                return no(
                    "the options: the half spread and the skew together, and the requote move, \
                     at most 50%",
                );
            }
            if o.own_move
                .is_some_and(|m| m <= Decimal::ZERO || m > Decimal::ONE)
            {
                return no(
                    "the options: the move of a series, above 0 and at most its half spread",
                );
            }
            if o.mark_inside && o.own_move.is_none() {
                return no("the options: a mark kept inside the quotes needs the move of a series");
            }
            if !REQUOTE.contains(&o.requote_interval.0)
                || !o.requote_interval.0.is_multiple_of(1_000_000)
            {
                return no("the options: a requote at least every 1 s to 60 s");
            }
        }
        let h = &self.hedge;
        if h.limit <= Decimal::ZERO || h.limit > MAX_XYZ || h.limit.normalize().scale() > 3 {
            return Err(format!(
                "the delta limit: above 0, at most {MAX_XYZ} XYZ, in steps of 0.001"
            ));
        }
        // Past this, two desks with opposite positions trade with each other
        // round after round: each fill turns both quotes over (ADR 0034).
        let steady = |half_spread: Decimal, skew: Decimal, size: Decimal, limit: Decimal| {
            skew * size <= half_spread * limit
        };
        if let Some(l) = &self.linear
            && !steady(
                l.half_spread,
                l.skew,
                // Its books lean together, so they are filled together.
                l.size * Decimal::from(self.books.linear_books().count()),
                h.limit,
            )
        {
            return no(
                "the skew of the linear books: a fill of one level of each moves the quotes by \
                 more than the half spread; lower the skew or the size, or raise the delta limit",
            );
        }
        if let Some(o) = &self.options {
            let size = Decimal::from(o.size.0);
            if !steady(o.half_spread, o.skew, size, Decimal::from(o.limit)) {
                return no(
                    "the skew of the options: a fill of one quote moves them by more than the \
                     half spread; lower the skew or the size, or raise the limit",
                );
            }
        }
        // What a hedge is set to is not read without one.
        if h.book.is_none() {
            return Ok(());
        }
        if h.band <= Decimal::ZERO || h.band > h.limit || h.band.normalize().scale() > 3 {
            return no("the hedge band: above 0, at most the delta limit, in steps of 0.001 XYZ");
        }
        if let Some(l) = &self.linear
            && l.size > h.limit
        {
            return no("the delta limit: at least the size of one level");
        }
        let lot = match h.book {
            Some(HedgeBook::Perpetual) => Decimal::ONE,
            Some(HedgeBook::Future) => Decimal::new(1, 2),
            Some(HedgeBook::Spot) | None => Decimal::ZERO,
        };
        if h.band < lot {
            return Err(format!(
                "the hedge band: at least one lot of the hedge book, {lot} XYZ"
            ));
        }
        if !GAP.contains(&h.gap.0) || !h.gap.0.is_multiple_of(1_000_000) {
            return no("the time between hedges: from 1 s to 1 h");
        }
        Ok(())
    }

    /// The notional at the initial index of everything its limits let it
    /// hold, in cash quanta; `None` if it has no value there.
    fn notional(&self, cfg: &RFullConfig) -> Option<i128> {
        let linear = self
            .linear
            .map_or(Decimal::ZERO, |l| l.limit)
            .checked_mul(Decimal::from(self.books.linear_books().count()))?;
        let options = self.options.map_or(Decimal::ZERO, |o| {
            Decimal::from(o.limit) * OPTION_LOT * Decimal::from(SERIES)
        });
        linear
            .checked_add(options)?
            .checked_add(self.hedge.limit)?
            .checked_mul(cfg.fundamental.s0)?
            .checked_mul(Decimal::from(1_000_000))
            .map(|x| x.ceil())
            .filter(|x| x.scale() == 0 && x.mantissa() >= 0)
            .map(|x| x.mantissa())
    }

    fn maker(&self, passes: bool) -> DeskMarketMaker {
        let linear = self
            .books
            .linear_books()
            .filter_map(|book| {
                let l = self.linear?.layout(book)?;
                Some(
                    LinearMarketMaker::new(LinearMmConfig {
                        book,
                        size: l.size,
                        half_spread: l.half_spread,
                        skew: l.skew,
                        limit: l.limit,
                    })
                    .with_ladder(Ladder {
                        levels: l.levels,
                        step: l.step,
                    })
                    .with_requote_move(l.requote_move)
                    .with_refill(l.refill.0 != 0),
                )
            })
            .collect();
        let options = self.options.map(|o| {
            OptionsMarketMaker::new(o.config())
                .with_passes(passes)
                .with_own_move(o.own_move)
                .with_mark_inside(o.mark_inside)
        });
        let h = &self.hedge;
        DeskMarketMaker::new(
            linear,
            options,
            h.limit,
            h.book.map(|book| HedgeConfig {
                book,
                band: h.band,
                gap: h.gap,
            }),
        )
    }
}

const fn book_words(book: LinearBook) -> &'static str {
    match book {
        LinearBook::Spot => "the spot book",
        LinearBook::Perpetual => "the perpetual",
        LinearBook::Future { .. } => "the futures",
    }
}

/// The ids of the desks of a run, ascending.
pub(crate) fn desk_ids(cfg: &RFullConfig) -> impl Iterator<Item = u32> {
    (DESK_FIRST..).take(cfg.desks.len())
}

/// The USDC the account of a desk starts with, in cash quanta: every
/// agent's, plus twice the notional of all its limits. Twice, because a
/// hedge can be as large as what it hedges. So no order of it is refused for
/// margin, as [`crate::rfull::maker_endowment`] does for a maker of one
/// book. The XYZ every agent starts with, 100,000, are more than all a desk
/// can sell in the spot book: its limit there and the delta of its options.
#[must_use]
pub fn desk_endowment(cfg: &RFullConfig, desk: &DeskLayout) -> i128 {
    crate::rfull::AGENT_CASH.saturating_add(desk.notional(cfg).unwrap_or(0).saturating_mul(2))
}

/// The rules of the desks of a run, as [`RFullConfig::validate`] asks.
pub(crate) fn valid(cfg: &RFullConfig) -> bool {
    if cfg.desks.is_empty() {
        return true;
    }
    // They are recorded after the value agents (version 22) and follow the
    // grid beside a population.
    let (Some(market), Some(_), Some(_)) = (&cfg.market, &cfg.takers, cfg.impact_level_cap) else {
        return false;
    };
    if !cfg.rolls_in_run() || cfg.desks.len() > MAX_DESKS {
        return false;
    }
    if cfg
        .desks
        .iter()
        .any(|d| d.check().is_err() || d.notional(cfg).is_none())
    {
        return false;
    }
    // Two makers of a book never have the same half spread.
    let distinct = |mut all: Vec<Decimal>| {
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        all.len() == n
    };
    let linear = linear_books().into_iter().all(|book| {
        let desks = cfg.desks.iter().filter_map(|d| {
            d.books
                .linear_books()
                .any(|b| b == book)
                .then(|| d.linear.map(|l| l.half_spread))?
        });
        let others = market.linear_makers.of(book).iter().map(|m| m.half_spread);
        distinct(
            std::iter::once(market.linear_half_spread)
                .chain(others)
                .chain(desks)
                .collect(),
        )
    });
    linear
        && distinct(
            std::iter::once(market.options_half_spread)
                .chain(
                    cfg.desks
                        .iter()
                        .filter_map(|d| d.options.map(|o| o.half_spread)),
                )
                .collect(),
        )
}

struct Desk {
    maker: DeskMarketMaker,
    slot: AgentSlot,
    /// Its refill delay, `None` to wait for the next mark, and whether the
    /// timer is armed.
    refill: Option<SimDuration>,
    armed: bool,
    peak: Decimal,
}

/// What a desk did in a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeskCounts {
    /// Its net delta at the end, in XYZ.
    pub net: Decimal,
    /// The largest absolute net delta after the marks of a second.
    pub peak: Decimal,
    /// The hedges it sent.
    pub hedges: u64,
    /// Its orders refused.
    pub rejected: u64,
}

/// The delta of an option at `mark`, as the desks have it and as the operator
/// sees it: one formula for both. `None` without a forward.
pub(crate) fn option_delta(spec: &ValidatedSpec, mark: &MarkEvent) -> Option<Decimal> {
    let greeks = unit_greeks(spec, mark.value, mark.t, mark.forward?.value)?;
    Some(greeks.unit.delta.round_dp(DELTA_DP))
}

/// The names of these desks: one on the options alone counts on from the
/// `base` options makers every run has.
pub(crate) fn desk_names(desks: &[DeskLayout], base: u32) -> Vec<String> {
    let (mut options, mut several) = (base, 0_u32);
    desks
        .iter()
        .map(|d| {
            let (kind, n) = if d.linear.is_none() {
                ("options", &mut options)
            } else {
                ("desk", &mut several)
            };
            *n += 1;
            format!("mm-{kind}-{n}")
        })
        .collect()
}

/// The desks of a run on the host's side.
pub(crate) struct DeskHost {
    desks: Vec<Desk>,
    /// The options listed, for their deltas; empty when no desk quotes them.
    series: BTreeMap<InstrumentId, ValidatedSpec>,
    options: bool,
}

impl DeskHost {
    pub(crate) fn new(cfg: &RFullConfig, inbound: SimDuration) -> Self {
        let options = quote_options(cfg);
        let desks = desk_ids(cfg)
            .zip(&cfg.desks)
            .map(|(id, d)| {
                let maker = d.maker(options);
                let slot = AgentSlot::new(AgentId(id), AccountId(id), maker.descriptor(), inbound);
                Desk {
                    maker,
                    slot,
                    refill: d.linear.map(|l| l.refill).filter(|r| r.0 != 0),
                    armed: false,
                    peak: Decimal::ZERO,
                }
            })
            .collect();
        Self {
            desks,
            series: BTreeMap::new(),
            options,
        }
    }

    /// Desk `n` of `layout` in place of the one there was, or a new one after
    /// the others for agent `id` (ADR 0033): on `specs`, the instruments
    /// listed, with the positions `held`. It quotes from the next marks on.
    pub(crate) fn start<S: ArrivalSink<AgentArrival>>(
        &mut self,
        cx: &mut S,
        (n, id): (Option<usize>, u32),
        layout: &DeskLayout,
        specs: &[ValidatedSpec],
        held: &[CoreOutput],
        inbound: SimDuration,
    ) -> usize {
        if layout.books.option && !self.options {
            self.options = true;
            self.series = specs
                .iter()
                .filter(|s| matches!(s.spec().kind, InstrumentKind::Option { .. }))
                .map(|s| (s.spec().id, s.clone()))
                .collect();
        }
        let maker = layout.maker(self.options);
        let refill = layout.linear.map(|l| l.refill).filter(|r| r.0 != 0);
        let n = match n.filter(|n| *n < self.desks.len()) {
            Some(n) => {
                let d = &mut self.desks[n];
                (d.maker, d.refill, d.armed) = (maker, refill, false);
                n
            }
            None => {
                let slot = AgentSlot::new(AgentId(id), AccountId(id), maker.descriptor(), inbound);
                self.desks.push(Desk {
                    maker,
                    slot,
                    refill,
                    armed: false,
                    peak: Decimal::ZERO,
                });
                self.desks.len() - 1
            }
        };
        let d = &mut self.desks[n];
        for spec in specs {
            let event = DeskEvent::Listed(spec.clone());
            d.maker
                .on_event(&mut AgentApi::new(&mut d.slot, cx), &event);
        }
        for report in held {
            let event = DeskEvent::Report(report.clone());
            d.maker
                .on_event(&mut AgentApi::new(&mut d.slot, cx), &event);
        }
        n
    }

    /// Desk `n` cancels its quotes and sends nothing more.
    pub(crate) fn withdraw<S: ArrivalSink<AgentArrival>>(&mut self, cx: &mut S, n: usize) {
        if let Some(d) = self.desks.get_mut(n) {
            d.maker.on_event(
                &mut AgentApi::new(&mut d.slot, cx),
                &DeskEvent::Withdraw(true),
            );
        }
    }

    pub(crate) fn slot(&mut self, n: usize) -> Option<&mut AgentSlot> {
        self.desks.get_mut(n).map(|d| &mut d.slot)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.desks.is_empty()
    }

    /// The net delta of each desk now, in XYZ, and the hedges it sent.
    pub(crate) fn deltas_now(&self) -> impl Iterator<Item = (Decimal, u64)> + '_ {
        self.desks.iter().map(|d| (d.maker.net(), d.maker.hedges()))
    }

    pub(crate) fn counts(&self) -> Vec<DeskCounts> {
        self.desks
            .iter()
            .map(|d| DeskCounts {
                net: d.maker.net(),
                peak: d.peak,
                hedges: d.maker.hedges(),
                rejected: d.maker.rejected(),
            })
            .collect()
    }

    fn all<S: ArrivalSink<AgentArrival>>(&mut self, cx: &mut S, event: &DeskEvent) {
        for d in &mut self.desks {
            d.maker.on_event(&mut AgentApi::new(&mut d.slot, cx), event);
        }
    }

    pub(crate) fn listed<S: ArrivalSink<AgentArrival>>(
        &mut self,
        cx: &mut S,
        spec: &ValidatedSpec,
    ) {
        if self.options && matches!(spec.spec().kind, InstrumentKind::Option { .. }) {
            self.series.insert(spec.spec().id, spec.clone());
        }
        self.all(cx, &DeskEvent::Listed(spec.clone()));
    }

    pub(crate) fn expired<S: ArrivalSink<AgentArrival>>(&mut self, cx: &mut S, id: InstrumentId) {
        self.series.remove(&id);
        self.all(cx, &DeskEvent::Expired(id));
    }

    /// About to settle: no desk quotes it any more, and each keeps its delta
    /// until it does.
    pub(crate) fn retired<S: ArrivalSink<AgentArrival>>(&mut self, cx: &mut S, id: InstrumentId) {
        self.all(cx, &DeskEvent::Retired(id));
    }

    /// The deltas of the options marked at this step, once for every desk.
    pub(crate) fn deltas<S: ArrivalSink<AgentArrival>>(&mut self, cx: &mut S, marks: &[MarkEvent]) {
        if self.series.is_empty() {
            return;
        }
        let deltas: Arc<[(InstrumentId, Decimal)]> = marks
            .iter()
            .filter_map(|m| {
                let spec = self.series.get(&m.instrument)?;
                Some((m.instrument, option_delta(spec, m)?))
            })
            .collect();
        if !deltas.is_empty() {
            self.all(cx, &DeskEvent::Deltas(deltas));
        }
    }

    pub(crate) fn mark<S: ArrivalSink<AgentArrival>>(
        &mut self,
        cx: &mut S,
        mark: &MarkEvent,
        pass: Pass,
    ) {
        self.all(
            cx,
            &DeskEvent::MarkPass {
                instrument: mark.instrument,
                value: mark.value,
                pass,
            },
        );
    }

    /// The end of a step's marks: the index, before the second pass of any
    /// options maker.
    pub(crate) fn index<S: ArrivalSink<AgentArrival>>(&mut self, cx: &mut S, index: Decimal) {
        self.all(cx, &DeskEvent::Fundamental(index));
    }

    /// The second pass of the options, and the hedges.
    pub(crate) fn marked<S: ArrivalSink<AgentArrival>>(&mut self, cx: &mut S) {
        self.all(cx, &DeskEvent::Marked);
        for d in &mut self.desks {
            d.peak = d.peak.max(d.maker.net().abs());
        }
    }

    /// A report of desk `n`. Gives the delay of a refill to arm: one timer
    /// at a time, which answers every fill up to its instant.
    pub(crate) fn report<S: ArrivalSink<AgentArrival>>(
        &mut self,
        cx: &mut S,
        n: usize,
        report: CoreOutput,
    ) -> Option<SimDuration> {
        let d = self.desks.get_mut(n)?;
        d.maker.on_event(
            &mut AgentApi::new(&mut d.slot, cx),
            &DeskEvent::Report(report),
        );
        d.refill.filter(|_| d.maker.refill_due() && !d.armed)
    }

    pub(crate) fn arm(&mut self, n: usize) {
        if let Some(d) = self.desks.get_mut(n) {
            d.armed = true;
        }
    }

    pub(crate) fn refill<S: ArrivalSink<AgentArrival>>(&mut self, cx: &mut S, n: usize) {
        if let Some(d) = self.desks.get_mut(n) {
            d.armed = false;
            d.maker
                .on_event(&mut AgentApi::new(&mut d.slot, cx), &DeskEvent::Refill);
        }
    }
}

/// Whether a desk of the run quotes the options: every options maker then
/// requotes in two passes.
pub(crate) fn quote_options(cfg: &RFullConfig) -> bool {
    cfg.desks.iter().any(|d| d.books.option)
}
