//! The in process options mapping (XM6-10a; DES-MARL 4.1, 4.3 and 4.4;
//! ADR 0016 sections 5, 12, 15 and 17): the agent's view of a moving
//! window of option series, built from its delivered reports only, and
//! the mapping of an action of market-maker-rs's [`OptionsProfile`] to
//! core commands.
//!
//! - **Slots.** At each decision the option slots are resolved by
//!   [`OptionsProfile::resolve_slots`] from the series the agent has been
//!   delivered as listed and not delisted and its last delivered index
//!   mark; never from core state. A slot with no series sends nothing and
//!   the step info counts it.
//! - **Refusals.** A row of heads that does not decode (a hedge on an
//!   option slot, a quote on the hedge lane, an instrument past the
//!   window, a head outside its grid) is refused: nothing is sent and the
//!   step info names it (ADR 0016 section 15).
//! - **Mapping.** On an option slot: quote, one sided, cancel and hold as
//!   ADR 0016 section 5, with the order bookkeeping, `max_commands` and the
//!   drop rule the single instrument mapping of `xynthex-rl` uses
//!   ([`crate::orders`]).
//!   On the hedge lane: a marketable IOC limit at the observed touch that
//!   reduces the net delta of DES-MARL 4.4 ([`OptionsProfile::net_delta`]),
//!   sized by the grid capped at [`hedge_cap_lots`] (ADR 0016 section 17);
//!   nothing before the first delivered index mark, nor while the side
//!   holds `max_orders` known or pending orders or one is pending.
//! - **Window cancels.** At a decision at which a series the agent has
//!   known orders on is in no slot (and is not the hedge lane), one
//!   `Cancel` per such order joins the decision's commands, under the
//!   same limit and drop rule; a dropped one is sent at a later decision.
//!
//! Every number that names a slot or sizes a hedge is exact; the float
//! path of the net delta is market-maker-rs's, which `xynthex-rl` calls
//! and does not copy.

use crate::account::Lifecycle;
use crate::account::ViewReport;
use crate::orders::{Orders, Planned, mid_offset_price};
use market_maker_rs::rl::{
    Lane, LinearPosition, ListedOption, OptionPosition, OptionsAction, OptionsKind, OptionsProfile,
    hedge_cap_lots,
};
use market_maker_rs::types::action::OptionStyle;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};
use xynthex_core::orders::{OrderKind, Side, Tif};
use xynthex_core::outputs::CoreOutput;
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::feed::Feed;
use xynthex_types::{
    AgentId, ClOrdId, InstrumentId, InstrumentKind, Lots, OptionRight, OrderId, SimDuration,
    SimTime, ValidatedSpec,
};

/// What the mapping needs besides the profile: the hedge lane and the
/// calendar day of the net delta.
#[derive(Debug, Clone, PartialEq)]
pub struct OptionsMappingConfig {
    /// The market-maker-rs profile: window, grids, `sigma_delta`.
    pub profile: OptionsProfile,
    /// The hedge lane's instrument: the perpetual (DES-MARL 4.1).
    pub hedge: InstrumentId,
    /// `calendar.day` in nanoseconds, the day of `tau` (DES-MARL 4.4,
    /// ECON 3.7).
    pub day_ns: u64,
}

/// Why a mapping configuration is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OptionsConfigError {
    /// The market-maker-rs profile does not validate.
    #[error("options profile: {0}")]
    Profile(String),
    /// A zero day.
    #[error("day_ns must be positive")]
    Day,
    /// The hedge lane is not a perpetual the venue lists at `t_0`.
    #[error("the hedge lane {0:?} is not a listed perpetual")]
    Hedge(InstrumentId),
    /// `day_ns` is not the venue calendar's day.
    #[error("day_ns {got} is not the venue calendar day {venue}")]
    VenueDay {
        /// The configuration's.
        got: u64,
        /// The venue's.
        venue: u64,
    },
}

impl OptionsMappingConfig {
    /// Checks the configuration on its own.
    ///
    /// # Errors
    ///
    /// [`OptionsConfigError::Profile`] or [`OptionsConfigError::Day`].
    pub fn validate(&self) -> Result<(), OptionsConfigError> {
        self.profile
            .validate()
            .map_err(|e| OptionsConfigError::Profile(e.to_string()))?;
        if self.day_ns == 0 {
            return Err(OptionsConfigError::Day);
        }
        Ok(())
    }

    /// Checks the configuration against a venue: its listing at `t_0` and
    /// its calendar day. The hedge lane must be a listed perpetual and
    /// `day_ns` the calendar's day.
    ///
    /// # Errors
    ///
    /// As [`OptionsMappingConfig::validate`], [`OptionsConfigError::Hedge`]
    /// and [`OptionsConfigError::VenueDay`].
    pub fn check_venue(
        &self,
        listing: &[ValidatedSpec],
        day: SimDuration,
    ) -> Result<(), OptionsConfigError> {
        self.validate()?;
        let perp = listing
            .iter()
            .any(|s| s.spec().id == self.hedge && s.spec().kind == InstrumentKind::Perpetual);
        if !perp {
            return Err(OptionsConfigError::Hedge(self.hedge));
        }
        if self.day_ns != day.0 {
            return Err(OptionsConfigError::VenueDay {
                got: self.day_ns,
                venue: day.0,
            });
        }
        Ok(())
    }
}

/// What one decision's options mapping did (the step info).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptionsInfo {
    /// The commands submitted, in submission order.
    pub commands: Vec<AgentCommand>,
    /// Commands dropped by the drop rule.
    pub dropped: u64,
    /// The instrument the action named, if its slot was filled.
    pub instrument: Option<InstrumentId>,
    /// The action named an empty slot: nothing was sent for it.
    pub empty_slot: bool,
    /// A quote side not sent for want of an observed touch or a size.
    pub skipped_quote: u64,
    /// A hedge whose `New` was not sent.
    pub skipped_hedge: bool,
    /// The window cancels added (sent or dropped).
    pub window_cancels: u64,
    /// The action was refused (ADR 0016 section 15): its heads do not
    /// decode to an action of the profile. Nothing was submitted.
    pub refused: Option<String>,
}

/// One instrument's position in the view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Holding {
    lots: i128,
    settled: bool,
}

/// The agent's view over a moving set of instruments, from its delivered
/// reports only.
#[derive(Debug, Clone)]
pub struct OptionsView {
    /// Listed and not delisted, as delivered.
    listed: BTreeMap<InstrumentId, ValidatedSpec>,
    /// Every spec ever delivered, for positions that outlive a listing.
    specs: BTreeMap<InstrumentId, ValidatedSpec>,
    index_mark: Option<Decimal>,
    holdings: BTreeMap<InstrumentId, Holding>,
    /// The last delivered venue mark of each series.
    marks: BTreeMap<InstrumentId, Decimal>,
    /// The limit of each known order, from its `Accepted` and `Replaced`.
    prices: BTreeMap<OrderId, xynthex_types::Ticks>,
    /// The open quantity of each own order: from its `New` while pending,
    /// then its `Replaced` and the `leaves` of its fills (XM6-17c2).
    sizes: BTreeMap<OrderId, Lots>,
    pending_sizes: BTreeMap<ClOrdId, Lots>,
    orders: Orders<InstrumentId>,
    lifecycle: Vec<Lifecycle>,
}

impl OptionsView {
    /// An empty view of `agent`.
    #[must_use]
    pub const fn new(agent: AgentId) -> Self {
        Self {
            listed: BTreeMap::new(),
            specs: BTreeMap::new(),
            index_mark: None,
            holdings: BTreeMap::new(),
            marks: BTreeMap::new(),
            prices: BTreeMap::new(),
            sizes: BTreeMap::new(),
            pending_sizes: BTreeMap::new(),
            orders: Orders::new(agent),
            lifecycle: Vec::new(),
        }
    }

    /// The last delivered index mark.
    #[must_use]
    pub const fn index_mark(&self) -> Option<Decimal> {
        self.index_mark
    }

    /// The signed lots the view holds in `instrument`.
    #[must_use]
    pub fn lots(&self, instrument: InstrumentId) -> i128 {
        self.holdings.get(&instrument).map_or(0, |h| h.lots)
    }

    /// The instruments listed and not delisted, as delivered.
    pub fn listed(&self) -> impl Iterator<Item = &ValidatedSpec> {
        self.listed.values()
    }

    /// A spec delivered at any time, listed or not.
    #[must_use]
    pub fn spec(&self, instrument: InstrumentId) -> Option<&ValidatedSpec> {
        self.specs.get(&instrument)
    }

    /// The last delivered venue mark of `instrument`.
    #[must_use]
    pub fn mark(&self, instrument: InstrumentId) -> Option<Decimal> {
        self.marks.get(&instrument).copied()
    }

    /// The limit of the first known order of the agent on `(instrument,
    /// side)`, from its delivered `Accepted` or `Replaced`.
    #[must_use]
    pub fn resting(&self, instrument: InstrumentId, side: Side) -> Option<xynthex_types::Ticks> {
        self.orders
            .known_on(instrument, Some(side))
            .first()
            .and_then(|o| self.prices.get(o).copied())
    }

    /// The open quantity of the agent's own known orders on `(instrument,
    /// side)` at `price` (XM6-17c2: `mm-depth` leaves its own size out of the
    /// book's depth).
    #[must_use]
    pub fn own_at(
        &self,
        instrument: InstrumentId,
        side: Side,
        price: xynthex_types::Ticks,
    ) -> Lots {
        let q = self
            .orders
            .known_on(instrument, Some(side))
            .iter()
            .filter(|o| self.prices.get(o) == Some(&price))
            .filter_map(|o| self.sizes.get(o))
            .map(|l| l.0)
            .sum();
        Lots(q)
    }

    /// The rejects delivered so far.
    #[must_use]
    pub const fn rejects(&self) -> u64 {
        self.orders.rejects()
    }

    /// The lifecycle events delivered so far.
    #[must_use]
    pub fn lifecycle(&self) -> &[Lifecycle] {
        &self.lifecycle
    }

    /// The known orders of the agent on `instrument`, ascending.
    #[must_use]
    pub fn known_on(&self, instrument: InstrumentId, side: Option<Side>) -> Vec<OrderId> {
        self.orders.known_on(instrument, side)
    }

    /// The known orders of the agent on `instrument` whose cancel has not
    /// been sent or has been answered (XM6-17d): those a cancel can still
    /// reach.
    #[must_use]
    pub fn cancellable_on(&self, instrument: InstrumentId) -> Vec<OrderId> {
        self.orders
            .known_on(instrument, None)
            .into_iter()
            .filter(|o| !self.orders.is_unanswered(*o))
            .collect()
    }

    /// The pending orders of the agent on `(instrument, side)`.
    #[must_use]
    pub fn pending_on(&self, instrument: InstrumentId, side: Side) -> usize {
        self.orders.pending_on(instrument, side)
    }

    /// A `ClOrdId` for a command the caller sends outside the mapping: the
    /// view never assigns it again, so the agent's ids stay increasing.
    pub fn reserve_cl_ord_id(&mut self) -> ClOrdId {
        self.orders.next_cl()
    }

    /// Takes one delivered report.
    pub fn absorb<R>(&mut self, report: &R)
    where
        for<'a> ViewReport: From<&'a R>,
    {
        match ViewReport::from(report) {
            ViewReport::Listed(specs) => {
                for spec in specs {
                    let id = spec.spec().id;
                    self.specs.insert(id, spec.clone());
                    self.listed.insert(id, spec);
                }
            }
            ViewReport::Expired(ids) => {
                for id in ids {
                    self.listed.remove(&id);
                }
            }
            ViewReport::Marks(index, marks) => {
                if index.is_some() {
                    self.index_mark = index;
                }
                self.marks.extend(marks);
            }
            ViewReport::Funding { .. } | ViewReport::Trades(_) => {}
            ViewReport::Lifecycle(event) => {
                if let Lifecycle::Settlement { instrument, .. } = &event {
                    let h = self.holdings.entry(*instrument).or_default();
                    h.lots = 0;
                    h.settled = true;
                }
                self.lifecycle.push(event);
            }
            ViewReport::Order(output) => {
                self.orders.absorb(&output);
                match &output {
                    CoreOutput::Accepted {
                        order,
                        limit,
                        cl_ord_id,
                        owner,
                        ..
                    } if *owner == xynthex_core::orders::Owner::Agent(self.orders.agent()) => {
                        self.prices.insert(*order, *limit);
                        if let Some(q) = self.pending_sizes.remove(cl_ord_id) {
                            self.sizes.insert(*order, q);
                        }
                    }
                    CoreOutput::Rejected { cl_ord_id, .. } => {
                        self.pending_sizes.remove(cl_ord_id);
                    }
                    CoreOutput::Replaced {
                        order, price, qty, ..
                    } => {
                        self.prices.insert(*order, *price);
                        if self.sizes.contains_key(order) {
                            self.sizes.insert(*order, *qty);
                        }
                    }
                    CoreOutput::Done { order, .. } => {
                        self.prices.remove(order);
                        self.sizes.remove(order);
                    }
                    // Own fills and, routed by account, the fills of a
                    // pass's liquidation orders (XM6-23).
                    CoreOutput::Fill(fill) => {
                        if let Some(s) = self.sizes.get_mut(&fill.order) {
                            *s = fill.leaves;
                        }
                        let h = self.holdings.entry(fill.instrument).or_default();
                        if !h.settled {
                            let lots = i128::from(fill.qty.0);
                            let signed = if fill.side == Side::Buy { lots } else { -lots };
                            h.lots = h.lots.saturating_add(signed);
                        }
                    }
                    CoreOutput::AdlClose(adl) => {
                        self.holdings.entry(adl.instrument).or_default().lots =
                            i128::from(adl.position);
                    }
                    _ => {}
                }
            }
        }
    }

    /// The listed options in the market-maker-rs form, with their ids, in
    /// id order: the input of [`OptionsProfile::resolve_slots`].
    fn listed_options(&self) -> (Vec<InstrumentId>, Vec<ListedOption>) {
        let mut ids = Vec::new();
        let mut listed = Vec::new();
        for (id, spec) in &self.listed {
            let s = spec.spec();
            if let (InstrumentKind::Option { strike, right }, Some(dated)) = (s.kind, s.dated) {
                let symbol = format!("{}-{}", s.underlying, dated.key().yyyymmdd());
                ids.push(*id);
                listed.push(ListedOption::new(
                    symbol,
                    dated.expiry.0,
                    Decimal::from(strike),
                    style(right),
                ));
            }
        }
        (ids, listed)
    }

    /// The instrument of each option slot at this view, `None` for an
    /// empty one (DES-MARL 4.1).
    ///
    /// # Errors
    ///
    /// The profile's error, as text, when the delivered listing names a
    /// series twice.
    pub fn slots(&self, cfg: &OptionsMappingConfig) -> Result<Vec<Option<InstrumentId>>, String> {
        let (ids, listed) = self.listed_options();
        let slots = cfg
            .profile
            .resolve_slots(self.index_mark, &listed)
            .map_err(|e| e.to_string())?;
        Ok(slots
            .into_iter()
            .map(|s| s.and_then(|k| ids.get(k).copied()))
            .collect())
    }

    /// The net delta of DES-MARL 4.4 at `t`, in base units: `None` before
    /// the first delivered index mark.
    ///
    /// # Errors
    ///
    /// market-maker-rs's error, as text.
    pub fn net_delta(
        &self,
        cfg: &OptionsMappingConfig,
        t: SimTime,
    ) -> Result<Option<Decimal>, String> {
        let Some(mark) = self.index_mark else {
            return Ok(None);
        };
        let mut linear = Vec::new();
        let mut options = Vec::new();
        for (id, h) in &self.holdings {
            if h.lots == 0 {
                continue;
            }
            let Some(spec) = self.specs.get(id) else {
                continue;
            };
            let s = spec.spec();
            let lots = Decimal::from(h.lots);
            let per_lot = base_per_lot(spec).ok_or("base units per lot overflow")?;
            match (s.kind, s.dated) {
                (InstrumentKind::Option { strike, right }, Some(dated)) => {
                    options.push(OptionPosition::new(
                        lots,
                        per_lot,
                        Decimal::from(strike),
                        style(right),
                        dated.expiry.0,
                    ));
                }
                (InstrumentKind::Future | InstrumentKind::Perpetual, _) => {
                    linear.push(LinearPosition::new(lots, per_lot));
                }
                // Spot is not a position of the CCP ledger the hedge reads.
                _ => {}
            }
        }
        cfg.profile
            .net_delta(mark, t.0, cfg.day_ns, &linear, &options)
            .map(Some)
            .map_err(|e| e.to_string())
    }

    /// [`OptionsView::map`] of a row of heads: a row that does not decode
    /// is refused (ADR 0016 section 15) and nothing is sent.
    ///
    /// # Errors
    ///
    /// As [`OptionsView::map`].
    pub fn map_heads(
        &mut self,
        cfg: &OptionsMappingConfig,
        feed: &Feed,
        heads: &[usize],
        t: SimTime,
        max_commands: u64,
    ) -> Result<OptionsInfo, String> {
        match cfg.profile.decode_action(heads) {
            Ok(action) => self.map(cfg, feed, &action, t, max_commands),
            Err(e) => Ok(OptionsInfo {
                refused: Some(e.to_string()),
                ..OptionsInfo::default()
            }),
        }
    }

    /// The commands of `action` at decision `t`, with the remembered
    /// cancels now due and the window cancels, under `max_commands` (ADR
    /// 0016 section 5; DES-MARL 4.1). An action the profile does not
    /// encode (a hedge on an option slot, a quote on the hedge lane, a slot
    /// or a grid index outside the profile) is refused and sends nothing.
    /// The bookkeeping moves as the commands are submitted.
    ///
    /// # Errors
    ///
    /// As [`OptionsView::slots`] and [`OptionsView::net_delta`].
    pub fn map(
        &mut self,
        cfg: &OptionsMappingConfig,
        feed: &Feed,
        action: &OptionsAction,
        t: SimTime,
        max_commands: u64,
    ) -> Result<OptionsInfo, String> {
        let mut info = OptionsInfo::default();
        if let Err(e) = cfg.profile.encode_action(action) {
            info.refused = Some(e.to_string());
            return Ok(info);
        }
        let slots = self.slots(cfg)?;
        let p = &cfg.profile;
        // Per instrument: cancels, then bid, then ask.
        let mut cancels: BTreeMap<InstrumentId, Vec<OrderId>> = BTreeMap::new();
        let mut bids: BTreeMap<InstrumentId, Planned> = BTreeMap::new();
        let mut asks: BTreeMap<InstrumentId, Planned> = BTreeMap::new();
        let size = |s: usize| p.sizes_lots.get(s).copied().map(Lots);
        match (action.lane, action.kind) {
            (_, OptionsKind::Hold) => {}
            (Lane::Option(slot), kind) => {
                let instrument = slots.get(slot).copied().flatten();
                info.instrument = instrument;
                if let Some(i) = instrument {
                    let top = feed.top(i);
                    let price = |side: Side, offset: usize| {
                        let offsets = match side {
                            Side::Buy => &p.bid_offsets_ticks,
                            Side::Sell => &p.ask_offsets_ticks,
                        };
                        offsets
                            .get(offset)
                            .and_then(|o| mid_offset_price(&top, side, *o))
                    };
                    let mut quote =
                        |orders: &mut Orders<InstrumentId>, side: Side, offset: usize| {
                            orders
                                .quote(i, side, price(side, offset), size(action.size))
                                .unwrap_or_else(|_| {
                                    info.skipped_quote = info.skipped_quote.saturating_add(1);
                                    None
                                })
                        };
                    match kind {
                        OptionsKind::Quote => {
                            if let Some(b) = quote(&mut self.orders, Side::Buy, action.bid) {
                                bids.insert(i, b);
                            }
                            if let Some(a) = quote(&mut self.orders, Side::Sell, action.ask) {
                                asks.insert(i, a);
                            }
                        }
                        OptionsKind::BidOnly | OptionsKind::AskOnly => {
                            let (own, other, offset) = if kind == OptionsKind::BidOnly {
                                (Side::Buy, Side::Sell, action.bid)
                            } else {
                                (Side::Sell, Side::Buy, action.ask)
                            };
                            cancels
                                .entry(i)
                                .or_default()
                                .extend(self.orders.known_on(i, Some(other)));
                            self.orders.remember_cancels(i, Some(other));
                            if let Some(q) = quote(&mut self.orders, own, offset) {
                                if own == Side::Buy {
                                    bids.insert(i, q);
                                } else {
                                    asks.insert(i, q);
                                }
                            }
                        }
                        OptionsKind::Cancel => {
                            cancels
                                .entry(i)
                                .or_default()
                                .extend(self.orders.known_on(i, None));
                            self.orders.remember_cancels(i, None);
                        }
                        // Refused above: a hedge on an option slot does not
                        // encode.
                        _ => {}
                    }
                } else {
                    info.empty_slot = true;
                }
            }
            (Lane::Hedge, OptionsKind::Hedge) => {
                let i = cfg.hedge;
                info.instrument = Some(i);
                cancels
                    .entry(i)
                    .or_default()
                    .extend(self.orders.known_on(i, None));
                let planned = self.hedge(cfg, feed, action.size, t)?;
                info.skipped_hedge = planned.is_none();
                match planned {
                    Some(h @ Planned::New(Side::Buy, ..)) => {
                        bids.insert(i, h);
                    }
                    Some(h) => {
                        asks.insert(i, h);
                    }
                    None => {}
                }
            }
            (Lane::Hedge, OptionsKind::Cancel) => {
                let i = cfg.hedge;
                info.instrument = Some(i);
                cancels
                    .entry(i)
                    .or_default()
                    .extend(self.orders.known_on(i, None));
                self.orders.remember_cancels(i, None);
            }
            // Refused above (a quote on the hedge lane), or a lane or kind
            // added to market-maker-rs later: nothing.
            _ => {}
        }
        // Window cancels: known orders on a series in no slot, the hedge
        // lane excepted, not already cancelled or awaiting an outcome.
        let in_window: BTreeSet<InstrumentId> = slots.iter().flatten().copied().collect();
        let outside: Vec<(OrderId, InstrumentId)> = self
            .orders
            .known()
            .filter(|(o, k)| {
                *k != cfg.hedge && !in_window.contains(k) && !self.orders.is_unanswered(*o)
            })
            .collect();
        for (order, instrument) in outside {
            let list = cancels.entry(instrument).or_default();
            if !list.contains(&order) {
                list.push(order);
                info.window_cancels = info.window_cancels.saturating_add(1);
            }
        }
        // Remembered cancels now due.
        for (order, k) in self.orders.due() {
            let list = cancels.entry(k).or_default();
            if !list.contains(&order) {
                list.push(order);
            }
        }
        // Submission order (instrument ascending: cancels, bid, ask), then
        // the drop rule.
        let mut instruments: BTreeSet<InstrumentId> = cancels.keys().copied().collect();
        instruments.extend(bids.keys().copied());
        instruments.extend(asks.keys().copied());
        let mut plan: Vec<(InstrumentId, Planned)> = Vec::new();
        for i in instruments {
            for order in cancels.get(&i).into_iter().flatten() {
                plan.push((i, Planned::Cancel(*order)));
            }
            plan.extend(bids.get(&i).map(|b| (i, *b)));
            plan.extend(asks.get(&i).map(|a| (i, *a)));
        }
        let (commands, dropped) = self.orders.submit(plan, max_commands, |k| k);
        for c in &commands {
            if let AgentCommand::New {
                qty,
                cl_ord_id: Some(cl),
                ..
            } = c
            {
                self.pending_sizes.insert(*cl, *qty);
            }
        }
        info.commands = commands;
        info.dropped = dropped;
        Ok(info)
    }

    /// The hedge of ADR 0016 section 17: a marketable IOC at the observed
    /// touch that reduces the net delta, its size the grid size capped by
    /// [`hedge_cap_lots`]; `None` when it sends nothing.
    fn hedge(
        &self,
        cfg: &OptionsMappingConfig,
        feed: &Feed,
        size: usize,
        t: SimTime,
    ) -> Result<Option<Planned>, String> {
        let i = cfg.hedge;
        let Some(net) = self.net_delta(cfg, t)? else {
            return Ok(None);
        };
        let Some(lot) = self.specs.get(&i).and_then(base_per_lot) else {
            return Ok(None);
        };
        let cap = hedge_cap_lots(net, lot).map_err(|e| e.to_string())?;
        let side = if net > Decimal::ZERO {
            Side::Sell
        } else {
            Side::Buy
        };
        let Some(grid) = cfg.profile.sizes_lots.get(size).copied() else {
            return Ok(None);
        };
        let lots = grid.min(cap);
        let max = usize::from(cfg.profile.max_orders);
        if lots == 0
            || self.orders.side_count(i, side) >= max
            || self.orders.pending_on(i, side) > 0
        {
            return Ok(None);
        }
        let top = feed.top(i);
        let touch = match side {
            Side::Sell => top.bid,
            Side::Buy => top.ask,
        };
        Ok(touch.map(|(price, _)| {
            Planned::New(
                side,
                OrderKind::Limit {
                    price,
                    tif: Tif::Ioc,
                },
                Lots(lots),
            )
        }))
    }
}

const fn style(right: OptionRight) -> OptionStyle {
    match right {
        OptionRight::Call => OptionStyle::Call,
        OptionRight::Put => OptionStyle::Put,
    }
}

/// Base units per lot: the contract size times the lot.
fn base_per_lot(spec: &ValidatedSpec) -> Option<Decimal> {
    spec.spec().contract_size.checked_mul(spec.spec().lot)
}

/// The gate's `max_commands` for an options profile (XM6-17d2):
/// `2 * max_orders + 1`, a full quote replaced on both sides of the
/// profile's order limit plus the hedge, 9 for the gate profile
/// (`max_orders` 4).
#[must_use]
pub fn gate_max_commands(profile: &OptionsProfile) -> u64 {
    2 * u64::from(profile.max_orders) + 1
}

/// The options gate configuration (DES-MARL 4 and 5): `E_w = 2`,
/// `K_w = 5` (20 option slots and the hedge lane), `hedge` as the hedge
/// lane, one decision a second for `max_steps`, `day_ns` for `tau`, and `sigma_delta = 0.5`. Offsets of 1, 2, 5 and 10 ticks from the
/// observed mid, sizes of 1, 2, 5 and 10 lots (four values, so the
/// DES-BENCH 5.1 levels "2nd" and "2nd last" differ), at most 4 resting orders per
/// side and series. Divisors: strike distance 100, time to expiry
/// 20 000 ms, offsets 100 ticks, depth 100 lots, venue mark 1 000,
/// position 100 lots, equity 100 (the trading result, XM6-10d), net delta 10; the hedge lane's are
/// those of the R-M2 gate profile (`xynthex_rl::gate_profile`).
///
/// # Errors
///
/// [`OptionsConfigError`] if market-maker-rs refuses the profile.
pub fn gate_config(
    max_steps: u64,
    hedge: InstrumentId,
    day_ns: u64,
) -> Result<OptionsMappingConfig, OptionsConfigError> {
    use market_maker_rs::rl::{ObservationScales, OptionsScales};
    let scales = OptionsScales::new(
        Decimal::from(100),
        Decimal::from(20_000),
        Decimal::from(100),
        Decimal::from(100),
        Decimal::from(1_000),
        Decimal::from(100),
        // EquityChange: the trading result since b_0 (XM6-10d), whose
        // changes lie within 50 USDC (measured -43.37 to 0.85 on the five rows).
        Decimal::from(100),
        Decimal::from(10),
    );
    let hedge_scales = ObservationScales {
        spread_ticks: Decimal::from(100),
        mid_change_ticks: Decimal::from(100),
        row_gap_ms: Decimal::from(1_000),
        size_lots: Decimal::from(1_000),
        position: Decimal::from(10),
        entry_gap: Decimal::ONE,
    };
    let profile = OptionsProfile::new(
        2,
        5,
        Decimal::new(5, 1),
        scales,
        hedge_scales,
        vec![1, 2, 5, 10],
        vec![1, 2, 5, 10],
        vec![1, 2, 5, 10],
        4,
        max_steps,
        1_000_000_000,
    );
    let cfg = OptionsMappingConfig {
        profile,
        hedge,
        day_ns,
    };
    cfg.validate()?;
    Ok(cfg)
}

/// The `SpecId` of an options profile as a training block records it:
/// `o<observation>-a<action>-r<reward>-e<episode>-<fingerprint hex>`.
///
/// # Errors
///
/// The profile's refusal, as text.
pub fn spec_id_text(profile: &OptionsProfile) -> Result<String, String> {
    Ok(spec_id_string(profile.id().map_err(|e| e.to_string())?))
}

/// A market-maker-rs `SpecId` as a training block records it, the one
/// formatter of the options and M4-01 profiles:
/// `o<observation>-a<action>-r<reward>-e<episode>-<fingerprint hex>`.
#[must_use]
pub fn spec_id_string(s: market_maker_rs::rl::SpecId) -> String {
    format!(
        "o{}-a{}-r{}-e{}-{:032x}",
        s.observation, s.action, s.reward, s.episode, s.fingerprint
    )
}
