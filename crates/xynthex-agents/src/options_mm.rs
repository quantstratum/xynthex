//! The X-M3 options market maker (XM3-16, plan section 3.4).
//!
//! CORE 14 B4 has one options market maker quoting both sides of every
//! listed series. An [`OptionsMarketMaker`] takes every option listed
//! (the grid listing of XM3-06, the new chain of a roll and the refresh
//! strikes of XM3-07) and quotes it with the X-M2 [`MarketMaker`]: integer
//! ticks and `Decimal`, no hashed container, no randomness. Its fair value
//! of a series is the published option mark, which the core prices through
//! its `b76` (CORE 8.5); the maker reads it and never prices on its own
//! (x-m2 section 3.6, UP-3 fallback). So it uses no `f64` and the tier is
//! `CrossPlatform`.
//!
//! - **Requotes.** A mark is stored, not quoted at once. The maker
//!   requotes every series from its latest mark when the fundamental moved
//!   by more than `requote_move` (a fraction) since the last requote, or
//!   when `requote_interval` passed since it; CORE 14 B4 sets one second.
//!   Between requotes, a series is quoted at its first mark (a new
//!   listing), and a side the venue freed (a fill, a venue cancel) is
//!   quoted again at the next mark of its series, at the price of the last
//!   requote, so a side is never missing for longer than one mark. The
//!   host forwards the marks of a step before its fundamental, so a
//!   requote the fundamental triggers reads the marks of the same step.
//! - **Timer (XM3-16b).** [`OmmEvent::Timer`] is a host wakeup at
//!   [`OptionsMarketMaker::next_requote`]; it requotes when one is due, so
//!   a `requote_interval` below the mark interval is effective. Between
//!   marks a requote prices from the latest mark of each series (the core
//!   `b76` is not run in the agent).
//! - **Refresh (XM3-16b).** With [`OptionsMarketMaker::with_refresh`] a
//!   requote replaces every resting order, changed or not: the cancel and
//!   replace traffic CORE 14 counts for its requote interval sweep (both
//!   sides of every series at every requote). Off by default: a requote
//!   then sends only the orders whose shape changed.
//! - **Two passes (ADR 0034).** With [`OptionsMarketMaker::with_passes`] a
//!   requote sends the side of each series that leads the move, and the
//!   other side at [`OmmEvent::Follow`], as the linear makers of a book
//!   with several do ([`MarketMaker::requote_pass`]). Off by default.
//! - **Own move (ADR 0034).** With [`OptionsMarketMaker::with_own_move`] a
//!   series is also requoted at its own mark, when that mark moved by a
//!   fraction of its half spread since its last quote, and a freed side is
//!   quoted again from the new mark. Off by default. With
//!   [`OptionsMarketMaker::with_mark_inside`] too, a series is also requoted
//!   when its mark is outside its resting quotes.
//! - **Depth (XM3-16b).** [`OptionsMarketMaker::with_ladder`] rests a
//!   [`Ladder`] of levels a side; one level by default.
//! - **Price floor.** A series whose mark is too small to bid one tick is
//!   quoted from `floor_ticks` ticks instead, so a deep out of the money
//!   series keeps both sides (section 6.1).
//! - **Listing and expiry.** The host forwards each `VenueOutput::Listed`
//!   as [`OmmEvent::Listed`] and each settled instrument as
//!   [`OmmEvent::Expired`]. A series is quoted until it expires; at expiry
//!   the maker forgets its book and sends nothing (the venue mass cancels
//!   and rejects any order in flight).
//! - **Venue cancels.** A `Done` with `Terminal::Cancelled(_)` it did not
//!   ask for (a mass cancel, or the `AutoDeleverage` cancel of ADR 0014)
//!   frees the side, quoted again at the next mark.
//! - **Position changes.** A `CoreOutput::AdlClose` report addressed to its
//!   account (ADR 0014 section 5) sets the position the skew and the
//!   inventory limit read, with no fill of its own.

use crate::market_maker::{Ladder, MarketMaker, MmEvent, Pass, QuoteParams};
use std::collections::BTreeMap;
use xynthex_core::outputs::CoreOutput;
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentDescriptor, ArrivalSink};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    Decimal, InstrumentId, InstrumentKind, Lots, SimDuration, SimTime, ValidatedSpec,
};

/// The configuration of the options market maker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionsMmConfig {
    /// Lots per quote.
    pub size: Lots,
    /// Half spread, as a fraction of the mark.
    pub half_spread: Decimal,
    /// Skew at the limit, as a fraction of the mark.
    pub skew: Decimal,
    /// Inventory limit per series, in lots.
    pub limit: u64,
    /// The fundamental move, as a fraction, beyond which it requotes.
    pub requote_move: Decimal,
    /// The longest time between two requotes.
    pub requote_interval: SimDuration,
    /// The smallest price it quotes from, in ticks.
    pub floor_ticks: u64,
}

/// Why an [`OptionsMmConfig`] is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OptionsMmConfigError {
    /// `size` is zero.
    #[error("the quote size is zero")]
    ZeroSize,
    /// `limit` is below `size`: it could never quote.
    #[error("the inventory limit is below the quote size")]
    LimitBelowSize,
    /// `half_spread` is not in `(0, 1)`.
    #[error("the half spread is not in (0, 1)")]
    HalfSpread,
    /// `skew` is negative, or `half_spread + skew` is not below 1.
    #[error("the skew is not in [0, 1 - half spread)")]
    Skew,
    /// `requote_move` is not in `(0, 1)`.
    #[error("the requote move is not in (0, 1)")]
    RequoteMove,
    /// `requote_interval` is zero.
    #[error("the requote interval is zero")]
    RequoteInterval,
    /// `floor_ticks` is zero.
    #[error("the price floor is zero ticks")]
    FloorTicks,
}

impl OptionsMmConfig {
    /// Checks the configuration.
    ///
    /// # Errors
    ///
    /// The first rule it breaks.
    pub fn validate(&self) -> Result<(), OptionsMmConfigError> {
        if self.size.0 == 0 {
            return Err(OptionsMmConfigError::ZeroSize);
        }
        if self.limit < self.size.0 {
            return Err(OptionsMmConfigError::LimitBelowSize);
        }
        if self.half_spread <= Decimal::ZERO || self.half_spread >= Decimal::ONE {
            return Err(OptionsMmConfigError::HalfSpread);
        }
        if self.skew < Decimal::ZERO || self.half_spread + self.skew >= Decimal::ONE {
            return Err(OptionsMmConfigError::Skew);
        }
        if self.requote_move <= Decimal::ZERO || self.requote_move >= Decimal::ONE {
            return Err(OptionsMmConfigError::RequoteMove);
        }
        if self.requote_interval.0 == 0 {
            return Err(OptionsMmConfigError::RequoteInterval);
        }
        if self.floor_ticks == 0 {
            return Err(OptionsMmConfigError::FloorTicks);
        }
        Ok(())
    }
}

/// What the options market maker receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OmmEvent {
    /// An instrument listed (`VenueOutput::Listed`).
    Listed(ValidatedSpec),
    /// An instrument settled at its expiry.
    Expired(InstrumentId),
    /// The fundamental: the value its requote threshold reads.
    Fundamental(Decimal),
    /// A published option mark, priced by the core `b76`.
    Mark {
        /// The series.
        instrument: InstrumentId,
        /// The mark.
        value: Decimal,
    },
    /// One of its execution reports.
    Report(CoreOutput),
    /// A host wakeup: it requotes if one is due at this instant.
    Timer,
    /// A withdraw window opens (`true`) or closes (XM5-11, DES-SCEN 4).
    Withdraw(bool),
    /// Every maker of the options sent its leading sides: now the others.
    /// Nothing without [`OptionsMarketMaker::with_passes`].
    Follow,
}

#[derive(Debug, Clone, Copy)]
struct Series {
    /// The chain: its expiry.
    expiry: SimTime,
    tick: Decimal,
    /// Its latest mark.
    mark: Option<Decimal>,
    /// The mark of its last quote.
    quoted: Option<Decimal>,
}

/// The options market maker on every listed series.
#[derive(Debug, Clone)]
pub struct OptionsMarketMaker {
    config: OptionsMmConfig,
    series: BTreeMap<InstrumentId, Series>,
    /// The fundamental at the last requote.
    reference: Option<Decimal>,
    /// The latest fundamental.
    fundamental: Option<Decimal>,
    /// The instant of the last requote.
    last_requote: Option<SimTime>,
    /// Requotes of every series done.
    requotes: u64,
    /// Listings refused (an option without dated terms).
    refused: u64,
    /// Replace unchanged orders at a requote.
    refresh: bool,
    /// Requote in two passes.
    passes: bool,
    /// The move of the mark of a series, as a fraction of its half spread,
    /// that requotes the series alone.
    own_move: Option<Decimal>,
    /// Whether a series its mark has left is requoted alone too.
    mark_inside: bool,
    /// The series whose other side is still to send, with its price and
    /// whether it is a refresh.
    follow: BTreeMap<InstrumentId, (Decimal, bool)>,
    mm: MarketMaker,
}

impl OptionsMarketMaker {
    /// A maker with nothing listed yet.
    #[must_use]
    pub fn new(config: OptionsMmConfig) -> Self {
        Self {
            config,
            series: BTreeMap::new(),
            reference: None,
            fundamental: None,
            last_requote: None,
            requotes: 0,
            refused: 0,
            refresh: false,
            passes: false,
            own_move: None,
            mark_inside: false,
            follow: BTreeMap::new(),
            mm: MarketMaker::new([]),
        }
    }

    /// The same maker resting `ladder` on every series. Set it before the
    /// first listing.
    #[must_use]
    pub fn with_ladder(mut self, ladder: Ladder) -> Self {
        self.mm = self.mm.with_ladder(ladder);
        self
    }

    /// The same maker replacing every resting order at each requote,
    /// changed or not, when `refresh` is set.
    #[must_use]
    pub const fn with_refresh(mut self, refresh: bool) -> Self {
        self.refresh = refresh;
        self
    }

    /// The same maker requoting in two passes, the second one at
    /// [`OmmEvent::Follow`]: for a run where several makers quote the
    /// options.
    #[must_use]
    pub const fn with_passes(mut self, passes: bool) -> Self {
        self.passes = passes;
        self
    }

    /// The same maker with the quotes of each series following its own mark:
    /// a series is requoted when its mark moved by `fraction` of its half
    /// spread since its last quote. A move of the fundamental too small to
    /// requote every series moves an option many times more, as a fraction,
    /// and a tight quote is then past the mark (ADR 0034). `None`, as
    /// without this, requotes by the fundamental and the interval alone.
    #[must_use]
    pub const fn with_own_move(mut self, fraction: Option<Decimal>) -> Self {
        self.own_move = fraction;
        self
    }

    /// The same maker with a second reason to requote a series alone, when
    /// `on` is set and it has a move of its own ([`Self::with_own_move`]): its
    /// mark is outside its resting bid and ask. What a maker holds moves its
    /// quotes to one side, so a small move of the mark, short of the
    /// fraction, leaves them. A series the skew alone keeps on one side of
    /// its mark is not requoted for it, nor one whose missing side the limit
    /// keeps away.
    #[must_use]
    pub const fn with_mark_inside(mut self, on: bool) -> Self {
        self.mark_inside = on;
        self
    }

    /// Its quoting, for the desk it is a part of.
    pub(crate) const fn quoting(&mut self) -> &mut MarketMaker {
        &mut self.mm
    }

    /// Its ladder.
    #[must_use]
    pub const fn ladder(&self) -> Ladder {
        self.mm.ladder()
    }

    /// When the interval makes its next requote due: the instant a host
    /// [`OmmEvent::Timer`] should fire. `None` before its first requote.
    #[must_use]
    pub fn next_requote(&self) -> Option<SimTime> {
        self.last_requote
            .map(|t| SimTime(t.0.saturating_add(self.config.requote_interval.0)))
    }

    /// Its bids and asks in `instrument`, sent or resting, by level.
    #[must_use]
    pub fn depth(&self, instrument: InstrumentId) -> (usize, usize) {
        self.mm.depth(instrument)
    }

    /// The series it quotes, in id order.
    pub fn series(&self) -> impl Iterator<Item = InstrumentId> + '_ {
        self.series.keys().copied()
    }

    /// The chains it quotes, by expiry, each with its series in id order.
    #[must_use]
    pub fn chains(&self) -> BTreeMap<SimTime, Vec<InstrumentId>> {
        let mut chains: BTreeMap<SimTime, Vec<InstrumentId>> = BTreeMap::new();
        for (id, s) in &self.series {
            chains.entry(s.expiry).or_default().push(*id);
        }
        chains
    }

    /// Whether it has a bid and an ask in `instrument`, sent or resting.
    #[must_use]
    pub fn sides(&self, instrument: InstrumentId) -> (bool, bool) {
        self.mm.sides(instrument)
    }

    /// Its position in `instrument`.
    #[must_use]
    pub fn position(&self, instrument: InstrumentId) -> i64 {
        self.mm.position(instrument)
    }

    /// Requotes of every series done.
    #[must_use]
    pub const fn requotes(&self) -> u64 {
        self.requotes
    }

    /// Listings refused: an option without dated terms.
    #[must_use]
    pub const fn refused(&self) -> u64 {
        self.refused
    }

    /// Rejections received.
    #[must_use]
    pub const fn rejected(&self) -> u64 {
        self.mm.rejected()
    }

    fn on_listed(&mut self, spec: &ValidatedSpec) {
        let s = spec.spec();
        if !matches!(s.kind, InstrumentKind::Option { .. }) {
            return;
        }
        let Some(dated) = s.dated else {
            self.refused = self.refused.saturating_add(1);
            return;
        };
        if self.series.contains_key(&s.id) {
            return;
        }
        self.series.insert(
            s.id,
            Series {
                expiry: dated.expiry,
                tick: s.tick,
                mark: None,
                quoted: None,
            },
        );
        self.mm.add(QuoteParams {
            instrument: s.id,
            tick: s.tick,
            size: self.config.size,
            half_spread: self.config.half_spread,
            skew: self.config.skew,
            limit: self.config.limit,
            past_limit: 0,
        });
    }

    fn on_expired(&mut self, instrument: InstrumentId) {
        if self.series.remove(&instrument).is_some() {
            // The venue mass cancels its resting orders at expiry and
            // rejects any order still in flight: nothing is sent.
            self.mm.forget_instrument(instrument);
            self.follow.remove(&instrument);
        }
    }

    /// The price it quotes `mark` from: at least `floor_ticks` ticks over
    /// `1 - half_spread - skew`, so the bid is at least one tick.
    fn floored(&self, tick: Decimal, mark: Decimal) -> Decimal {
        let room = Decimal::ONE - self.config.half_spread - self.config.skew;
        let floor = tick * Decimal::from(self.config.floor_ticks);
        let floor = floor.checked_div(room).unwrap_or(floor);
        mark.max(floor)
    }

    fn quote<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        instrument: InstrumentId,
        mark: Decimal,
        refresh: bool,
    ) {
        let Some(series) = self.series.get_mut(&instrument) else {
            return;
        };
        series.quoted = Some(mark);
        let tick = series.tick;
        let price = self.floored(tick, mark);
        if self.passes {
            // One not followed yet: the prices of the new quote replace it.
            self.follow.insert(instrument, (price, refresh));
            self.mm
                .requote(api, instrument, price, refresh, Some(Pass::Lead));
            return;
        }
        if refresh {
            self.mm.refresh(api, instrument, price);
            return;
        }
        self.mm.on_event(
            api,
            &MmEvent::Mark {
                instrument,
                value: price,
            },
        );
    }

    /// Requotes every series with a mark, in id order.
    fn requote_all<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>) {
        let now = api.now();
        let marks: Vec<(InstrumentId, Decimal)> = self
            .series
            .iter()
            .filter_map(|(id, s)| s.mark.map(|m| (*id, m)))
            .collect();
        for (id, mark) in marks {
            self.quote(api, id, mark, self.refresh);
        }
        self.reference = self.fundamental;
        self.last_requote = Some(now);
        self.requotes = self.requotes.saturating_add(1);
    }

    /// Whether the fundamental moved beyond the threshold, or the interval
    /// passed, since the last requote.
    fn due(&self, now: SimTime) -> bool {
        let Some(last) = self.last_requote else {
            return true;
        };
        if now.0.saturating_sub(last.0) >= self.config.requote_interval.0 {
            return true;
        }
        match (self.reference, self.fundamental) {
            (Some(r), Some(f)) if r > Decimal::ZERO => (f - r).abs() > r * self.config.requote_move,
            (None, Some(_)) => true,
            _ => false,
        }
    }

    fn on_mark<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        instrument: InstrumentId,
        value: Decimal,
    ) {
        let Some(series) = self.series.get_mut(&instrument) else {
            return;
        };
        series.mark = Some(value);
        let quoted = series.quoted;
        if let Some(fraction) = self.own_move {
            // The fundamental of this step comes after its marks: a requote
            // of every series waits for it, and reads none of an older step.
            let step = value * self.config.half_spread * fraction;
            let tick = series.tick;
            let due = quoted.is_none_or(|q| (value - q).abs() >= step)
                || if self.mark_inside {
                    self.mm.mends(instrument, self.floored(tick, value))
                } else {
                    self.mm.sides(instrument) != (true, true)
                };
            if due {
                self.quote(api, instrument, value, false);
            }
            return;
        }
        if self.due(api.now()) {
            self.requote_all(api);
            return;
        }
        match quoted {
            // A new series: quoted at its first mark.
            None => self.quote(api, instrument, value, false),
            // A side the venue freed: quoted again at the last price.
            Some(q) if self.mm.sides(instrument) != (true, true) => {
                self.quote(api, instrument, q, false);
            }
            Some(_) => {}
        }
    }
}

impl Agent<OmmEvent> for OptionsMarketMaker {
    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: "options-market-maker".to_owned(),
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
        event: &OmmEvent,
    ) {
        match event {
            OmmEvent::Listed(spec) => self.on_listed(spec),
            OmmEvent::Expired(instrument) => self.on_expired(*instrument),
            OmmEvent::Fundamental(value) => {
                self.fundamental = Some(*value);
                let quoting = self.last_requote.is_some() || self.own_move.is_some();
                if quoting && self.due(api.now()) {
                    self.requote_all(api);
                }
            }
            OmmEvent::Mark { instrument, value } => self.on_mark(api, *instrument, *value),
            OmmEvent::Timer => {
                if self.last_requote.is_some() && self.due(api.now()) {
                    self.requote_all(api);
                }
            }
            OmmEvent::Report(report) => self.mm.on_event(api, &MmEvent::Report(report.clone())),
            OmmEvent::Withdraw(on) => self.mm.withdraw(api, *on),
            OmmEvent::Follow => {
                for (id, (price, refresh)) in core::mem::take(&mut self.follow) {
                    self.mm.requote(api, id, price, refresh, Some(Pass::Follow));
                }
            }
        }
    }
}
