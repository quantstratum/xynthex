//! The X-M3 linear market makers (XM3-15, plan section 3.4).
//!
//! CORE 14 B4 has one market maker per linear book: the spot, the perpetual
//! and each of the five futures. A [`LinearMarketMaker`] is bound to one
//! book by role at the initial listing: the future of rank `k` is the `k`th
//! nearest future by expiry (then by id). From its first mark (or the first
//! expiry) it keeps that instrument until the instrument expires; then it
//! takes the next future listed, the replacement of the roll. The other
//! makers do not move, so they keep their quotes and positions. The quoting is the
//! X-M2 [`MarketMaker`] on that one instrument: integer ticks and `Decimal`,
//! no `f64`, no hashed container, no randomness, so the tier is
//! `CrossPlatform`.
//!
//! - **Listing.** The host forwards each `VenueOutput::Listed` (the grid
//!   listing of XM3-06, and the replacement of a roll) as
//!   [`LmmEvent::Listed`]; the maker quotes an instrument only after its
//!   listing and its first mark.
//! - **Expiry.** The host forwards each settled instrument as
//!   [`LmmEvent::Expired`]; the venue mass cancels the resting orders.
//! - **Venue cancels.** Any `Done` with `Terminal::Cancelled(_)` that it did
//!   not ask for (a mass cancel, or the `AutoDeleverage` cancel of ADR 0014)
//!   frees the side, and the next mark quotes it again.
//! - **Position changes.** A `CoreOutput::AdlClose` report addressed to its
//!   account (ADR 0014 section 5) sets the position the skew and the
//!   inventory limit read, with no fill of its own. It applies to the
//!   instrument it quotes now only; for any other instrument it is a
//!   no-op, since that maker holds no book there.
//! - **Requote threshold.** With [`LinearMarketMaker::with_requote_move`]
//!   it keeps quoting around the mark of its last requote (its anchor)
//!   until a mark is at least that fraction away from it, so a deep ladder
//!   is not replaced at every mark. Zero by default: every mark moves it.
//! - **Refill.** With [`LinearMarketMaker::with_refill`] a fill of its
//!   instrument asks the host for a [`LmmEvent::Refill`]
//!   ([`LinearMarketMaker::take_refill`]), which requotes around the
//!   anchor: the filled levels rest again, at the skew of the new
//!   position, without waiting for the next mark. Off by default.

use crate::market_maker::{Ladder, MarketMaker, MmEvent, Pass, QuoteParams};
use std::collections::BTreeMap;
use xynthex_core::outputs::CoreOutput;
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentDescriptor, ArrivalSink};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    Decimal, InstrumentId, InstrumentKind, Lots, SimDuration, SimTime, ValidatedSpec,
};

/// The linear book a maker quotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinearBook {
    /// The spot book.
    Spot,
    /// The perpetual.
    Perpetual,
    /// The future of this rank: 0 is the nearest active expiry.
    Future {
        /// The rank.
        rank: usize,
    },
}

/// The configuration of one linear market maker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinearMmConfig {
    /// Its book.
    pub book: LinearBook,
    /// Lots per quote.
    pub size: Lots,
    /// Half spread, as a fraction of the mark.
    pub half_spread: Decimal,
    /// Skew at the limit, as a fraction of the mark.
    pub skew: Decimal,
    /// Inventory limit in lots.
    pub limit: u64,
}

/// Why a [`LinearMmConfig`] is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LinearMmConfigError {
    /// `size` is zero.
    #[error("the quote size is zero")]
    ZeroSize,
    /// `limit` is below `size`: it could never quote.
    #[error("the inventory limit is below the quote size")]
    LimitBelowSize,
    /// `half_spread` is not in `(0, 1)`.
    #[error("the half spread is not in (0, 1)")]
    HalfSpread,
    /// `skew` is negative or not below 1.
    #[error("the skew is not in [0, 1)")]
    Skew,
}

impl LinearMmConfig {
    /// Checks the configuration.
    ///
    /// # Errors
    ///
    /// The first rule it breaks.
    pub fn validate(&self) -> Result<(), LinearMmConfigError> {
        if self.size.0 == 0 {
            return Err(LinearMmConfigError::ZeroSize);
        }
        if self.limit < self.size.0 {
            return Err(LinearMmConfigError::LimitBelowSize);
        }
        if self.half_spread <= Decimal::ZERO || self.half_spread >= Decimal::ONE {
            return Err(LinearMmConfigError::HalfSpread);
        }
        if self.skew < Decimal::ZERO || self.skew >= Decimal::ONE {
            return Err(LinearMmConfigError::Skew);
        }
        Ok(())
    }

    /// One maker per linear book of CORE 14 B4: the spot, the perpetual and
    /// `futures` futures, in that order, with the same quoting parameters.
    #[must_use]
    pub fn per_book(self, futures: usize) -> Vec<Self> {
        [LinearBook::Spot, LinearBook::Perpetual]
            .into_iter()
            .chain((0..futures).map(|rank| LinearBook::Future { rank }))
            .map(|book| Self { book, ..self })
            .collect()
    }
}

/// What a linear market maker receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LmmEvent {
    /// An instrument listed (`VenueOutput::Listed`).
    Listed(ValidatedSpec),
    /// An instrument settled at its expiry.
    Expired(InstrumentId),
    /// A published mark.
    Mark {
        /// The instrument.
        instrument: InstrumentId,
        /// The mark.
        value: Decimal,
    },
    /// One of its execution reports, or an ADL close of its account.
    Report(CoreOutput),
    /// One pass of a published mark, for a book with several makers
    /// ([`MarketMaker::requote_pass`]): the host sends [`Pass::Lead`] to
    /// every maker and then [`Pass::Follow`], in place of
    /// [`LmmEvent::Mark`].
    MarkPass {
        /// The instrument.
        instrument: InstrumentId,
        /// The mark.
        value: Decimal,
        /// The pass.
        pass: Pass,
    },
    /// A withdraw window opens (`true`) or closes (XM5-11, DES-SCEN 4).
    Withdraw(bool),
    /// The host's answer to [`LinearMarketMaker::take_refill`]: requote
    /// around the anchor, so the levels its fills emptied rest again.
    Refill,
}

/// A market maker on one linear book.
#[derive(Debug, Clone)]
pub struct LinearMarketMaker {
    config: LinearMmConfig,
    /// Ticks of the listed instruments of its kind.
    ticks: BTreeMap<InstrumentId, Decimal>,
    /// Active futures by `(expiry, id)`; empty for spot and perpetual.
    futures: BTreeMap<(SimTime, InstrumentId), ()>,
    /// The instrument it quotes now.
    target: Option<InstrumentId>,
    /// Set by its first mark or the first expiry: from then on it keeps
    /// its instrument until that instrument expires.
    bound: bool,
    /// Listings refused (a future without dated terms).
    refused: u64,
    /// A mark moves its quotes only when it is at least this fraction away
    /// from the anchor; zero moves them at every mark.
    requote_move: Decimal,
    /// The weight of the fair price in the price it quotes around.
    fair_weight: Decimal,
    /// The lots it takes past its limit.
    past_limit: u64,
    /// The mark its quotes are built around: the mark of its last requote.
    anchor: Option<Decimal>,
    /// A fill of its instrument asks for a refill.
    refill: bool,
    /// A fill arrived since the last refill or mark.
    filled: bool,
    mm: MarketMaker,
}

impl LinearMarketMaker {
    /// A maker on `config.book`, with nothing listed yet.
    #[must_use]
    pub fn new(config: LinearMmConfig) -> Self {
        Self {
            config,
            ticks: BTreeMap::new(),
            futures: BTreeMap::new(),
            target: None,
            bound: false,
            refused: 0,
            requote_move: Decimal::ZERO,
            fair_weight: Decimal::ZERO,
            past_limit: 0,
            anchor: None,
            refill: false,
            filled: false,
            mm: MarketMaker::new([]),
        }
    }

    /// The same maker with level `i` resting `size + i * size_step` lots
    /// (see [`MarketMaker::with_size_step`]); zero by default.
    #[must_use]
    pub fn with_size_step(mut self, size_step: u64) -> Self {
        self.mm = self.mm.with_size_step(size_step);
        self
    }

    /// The same maker moving its quotes only when a mark is at least
    /// `requote_move` (a fraction of the anchor) away from the mark of its
    /// last requote. Zero, the default, moves them at every mark.
    #[must_use]
    pub const fn with_requote_move(mut self, requote_move: Decimal) -> Self {
        self.requote_move = requote_move;
        self
    }

    /// The same maker quoting around the mark moved toward the fair price by
    /// `weight` of the distance ([`Self::around`]): one quotes around the
    /// fair price, zero, the default, around the mark.
    #[must_use]
    pub const fn with_fair_weight(mut self, weight: Decimal) -> Self {
        self.fair_weight = weight;
        self
    }

    /// The same maker with `lots` past its inventory limit, which it takes at
    /// the skew of the limit ([`QuoteParams::past_limit`]); zero, the default,
    /// stops at the limit.
    #[must_use]
    pub const fn with_past_limit(mut self, lots: u64) -> Self {
        self.past_limit = lots;
        self
    }

    /// The price it quotes around at a published `mark` whose fair price is
    /// `fair`; the mark without one. The host gives it as the value of
    /// [`LmmEvent::MarkPass`].
    #[must_use]
    pub fn around(&self, mark: Decimal, fair: Option<Decimal>) -> Decimal {
        match fair {
            Some(f) if !self.fair_weight.is_zero() => mark - self.fair_weight * (mark - f),
            _ => mark,
        }
    }

    /// The same maker asking for a [`LmmEvent::Refill`] after a fill of
    /// its instrument ([`Self::take_refill`]). Off by default: a filled
    /// level rests again at the next mark.
    #[must_use]
    pub const fn with_refill(mut self, refill: bool) -> Self {
        self.refill = refill;
        self
    }

    /// Whether a fill of its instrument arrived since the last call, the
    /// last refill or the last mark, for a maker with refill on: the host
    /// then sends it one [`LmmEvent::Refill`]. Always `false` with refill
    /// off.
    pub const fn take_refill(&mut self) -> bool {
        let due = self.refill && self.filled;
        self.filled = false;
        due
    }

    /// The mark its quotes are built around, once it has one.
    #[must_use]
    pub const fn anchor(&self) -> Option<Decimal> {
        self.anchor
    }

    /// The lots it rests at `level` of its ladder (0 is the nearest).
    #[must_use]
    pub fn lots_at(&self, level: usize) -> Lots {
        self.mm.lots_at(self.config.size, level)
    }

    /// The mark to quote around at a published mark of `value`: the anchor
    /// while `value` is within the requote threshold of it, else `value`,
    /// the new anchor.
    fn anchored(&mut self, value: Decimal) -> Decimal {
        if let Some(a) = self.anchor
            && self.requote_move > Decimal::ZERO
            && a > Decimal::ZERO
            && (value - a).abs() < self.requote_move * a
        {
            return a;
        }
        self.anchor = Some(value);
        value
    }

    /// The same maker resting `ladder` on its instrument (XM3-16b, CORE 14
    /// resting depth); one level by default. Set it before the first
    /// listing.
    #[must_use]
    pub fn with_ladder(mut self, ladder: Ladder) -> Self {
        self.mm = self.mm.with_ladder(ladder);
        self
    }

    /// Its ladder.
    #[must_use]
    pub const fn ladder(&self) -> Ladder {
        self.mm.ladder()
    }

    /// Its bids and asks in its instrument, sent or resting, by level.
    #[must_use]
    pub fn depth(&self) -> (usize, usize) {
        self.target.map_or((0, 0), |i| self.mm.depth(i))
    }

    /// Its quoting, for the desk it is a part of.
    pub(crate) const fn quoting(&mut self) -> &mut MarketMaker {
        &mut self.mm
    }

    /// Its book.
    #[must_use]
    pub const fn book(&self) -> LinearBook {
        self.config.book
    }

    /// The instrument it quotes now, if its book has one listed.
    #[must_use]
    pub const fn target(&self) -> Option<InstrumentId> {
        self.target
    }

    /// Whether it has a bid and an ask in its instrument, sent or resting.
    #[must_use]
    pub fn sides(&self) -> (bool, bool) {
        self.target.map_or((false, false), |i| self.mm.sides(i))
    }

    /// Its position in `instrument`.
    #[must_use]
    pub fn position(&self, instrument: InstrumentId) -> i64 {
        self.mm.position(instrument)
    }

    /// Listings refused: a future without dated terms.
    #[must_use]
    pub const fn refused(&self) -> u64 {
        self.refused
    }

    /// Rejections received.
    #[must_use]
    pub const fn rejected(&self) -> u64 {
        self.mm.rejected()
    }

    fn params(&self, instrument: InstrumentId, tick: Decimal) -> QuoteParams {
        QuoteParams {
            instrument,
            tick,
            size: self.config.size,
            half_spread: self.config.half_spread,
            skew: self.config.skew,
            limit: self.config.limit,
            past_limit: self.past_limit,
        }
    }

    /// The instrument its book designates at the initial listing.
    fn designated(&self) -> Option<InstrumentId> {
        match self.config.book {
            LinearBook::Spot | LinearBook::Perpetual => self.ticks.keys().next().copied(),
            LinearBook::Future { rank } => self.futures.keys().nth(rank).map(|(_, id)| *id),
        }
    }

    fn quote(&mut self, instrument: InstrumentId) {
        if let Some(tick) = self.ticks.get(&instrument).copied() {
            self.mm.add(self.params(instrument, tick));
        }
        self.target = Some(instrument);
    }

    fn on_listed(&mut self, spec: &ValidatedSpec) {
        let s = spec.spec();
        let mine = matches!(
            (self.config.book, s.kind),
            (LinearBook::Spot, InstrumentKind::Spot)
                | (LinearBook::Perpetual, InstrumentKind::Perpetual)
                | (LinearBook::Future { .. }, InstrumentKind::Future)
        );
        if !mine {
            return;
        }
        let expiry = match (s.kind, s.dated) {
            (InstrumentKind::Future, Some(d)) => Some(d.expiry),
            // A future without its dated terms cannot be ranked: refused.
            (InstrumentKind::Future, None) => {
                self.refused = self.refused.saturating_add(1);
                return;
            }
            _ => None,
        };
        self.ticks.insert(s.id, s.tick);
        if let Some(expiry) = expiry {
            self.futures.insert((expiry, s.id), ());
        }
        if self.bound {
            // After the initial listing only a maker whose instrument
            // expired takes the next listing of its kind (the replacement).
            if self.target.is_none() {
                self.quote(s.id);
            }
            return;
        }
        // The initial listing: no quote is out yet (quotes follow marks,
        // and the first mark binds), so the designation may still move.
        let next = self.designated();
        if next != self.target {
            if let Some(old) = self.target {
                self.mm.forget_instrument(old);
            }
            self.target = None;
            if let Some(new) = next {
                self.quote(new);
            }
        }
    }

    fn on_expired(&mut self, instrument: InstrumentId) {
        self.bound = true;
        if self.ticks.remove(&instrument).is_none() {
            return;
        }
        self.futures.retain(|(_, id), ()| *id != instrument);
        if self.target == Some(instrument) {
            // The venue mass cancels its resting orders at expiry and
            // rejects any order still in flight, so nothing is cancelled
            // here and no order can rest as an orphan.
            self.mm.forget_instrument(instrument);
            self.target = None;
            // The next instrument of its book has its own mark.
            self.anchor = None;
            self.filled = false;
        }
    }
}

impl Agent<LmmEvent> for LinearMarketMaker {
    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: "linear-market-maker".to_owned(),
            crate_name: "xynthex-agents".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            tier: Tier::CrossPlatform,
            think: SimDuration(0),
        }
    }

    fn on_start<S: ArrivalSink<AgentArrival>>(&mut self, _api: &mut AgentApi<'_, S>) {}

    fn on_event<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        event: &LmmEvent,
    ) {
        match event {
            LmmEvent::Listed(spec) => self.on_listed(spec),
            LmmEvent::Expired(instrument) => self.on_expired(*instrument),
            LmmEvent::Mark { instrument, value } => {
                if Some(*instrument) == self.target {
                    self.bound = true;
                    let value = self.anchored(*value);
                    // A mark requotes every level, the filled ones too.
                    self.filled = false;
                    self.mm.on_event(
                        api,
                        &MmEvent::Mark {
                            instrument: *instrument,
                            value,
                        },
                    );
                }
            }
            LmmEvent::MarkPass {
                instrument,
                value,
                pass,
            } => {
                if Some(*instrument) == self.target {
                    // The first pass takes the mark, as `Mark` does; the
                    // second quotes around the anchor the first one set.
                    let value = match pass {
                        Pass::Lead => {
                            self.bound = true;
                            self.filled = false;
                            Some(self.anchored(*value))
                        }
                        Pass::Follow => self.anchor,
                    };
                    if let Some(value) = value {
                        self.mm.requote_pass(api, *instrument, value, *pass);
                    }
                }
            }
            LmmEvent::Report(report) => {
                if let CoreOutput::Fill(fill) = report
                    && Some(fill.instrument) == self.target
                {
                    self.filled = true;
                }
                self.mm.on_event(api, &MmEvent::Report(report.clone()));
            }
            LmmEvent::Withdraw(on) => self.mm.withdraw(api, *on),
            LmmEvent::Refill => {
                self.filled = false;
                if let (Some(instrument), Some(value)) = (self.target, self.anchor) {
                    self.mm.on_event(api, &MmEvent::Mark { instrument, value });
                }
            }
        }
    }
}
