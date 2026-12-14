//! The agent's own view, built from its delivered reports only (ADR 0016
//! section 4: the `AccountView` of CORE 5.1), and the action mapping of
//! ADR 0016 section 5.
//!
//! The view never reads the ledger or any core state: a report changes it
//! when the shim returns it with a decision delivery, after its outbound
//! latency.

use crate::host::ViewReport;
use crate::profile::Profile;
use market_maker_rs::backtest::kernel::{Observation, QuoteSide, Status};
use market_maker_rs::rl::{InstrumentAction, PreviousRow, RlAction};
use rust_decimal::Decimal;
use xynthex_agents::orders::{Orders, Planned, mid_offset_price};
use xynthex_core::ledger::CcpFlow;
use xynthex_core::orders::{OrderKind, Side, Tif};
use xynthex_core::outputs::CoreOutput;
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::feed::Feed;
use xynthex_scenarios::lockstep_rfull::Lifecycle;
use xynthex_types::{AgentId, InstrumentId, Lots, OrderId, SimTime};

/// One instrument of the view.
#[derive(Debug, Clone, Default)]
struct Book {
    /// Signed lots, from delivered fills.
    lots: i128,
    /// The average entry of the open position, in ticks: set by the fill
    /// that opens or crosses it, weighted by the fills that add to it, and
    /// unchanged by the fills that reduce it.
    avg_ticks: Decimal,
    fills: u64,
    /// A settlement row of the instrument was delivered: the position is
    /// closed and the instrument delisted, so no later fill applies.
    settled: bool,
}

/// What one decision's mapping did (ADR 0016 section 5, the step info).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MappingInfo {
    /// The commands submitted, in submission order.
    pub commands: Vec<AgentCommand>,
    /// Commands dropped by the drop rule.
    pub dropped: u64,
    /// A hedge whose `New` was not sent.
    pub skipped_hedge: bool,
    /// A quote side not sent for want of an observed touch.
    pub skipped_quote: u64,
    /// The action was refused (ADR 0016 section 15): its heads do not
    /// decode to an action of the spec, or decode to a kind the environment
    /// does not map. Nothing was submitted; the refusal is taped and
    /// penalised as a rejection.
    pub refused: Option<String>,
}

/// The agent's view and its order bookkeeping.
#[derive(Debug, Clone)]
pub struct AccountView {
    books: Vec<Book>,
    venue: Vec<InstrumentId>,
    orders: Orders<usize>,
    /// Feature memory, per instrument.
    previous: Vec<Option<PreviousRow>>,
    /// The funding flows delivered so far, with their funding instants
    /// (ADR 0016 sections 4 and 12).
    funding: Vec<(SimTime, CcpFlow)>,
    /// The lifecycle events delivered so far (XM6-23): settlement and
    /// exercise rows, the account's liquidation records and its side of
    /// an ADL, in delivery order.
    lifecycle: Vec<Lifecycle>,
}

impl AccountView {
    /// An empty view of `agent` for `profile`.
    #[must_use]
    pub fn new(agent: AgentId, profile: &Profile) -> Self {
        let n = profile.venue().len();
        Self {
            books: vec![Book::default(); n],
            venue: profile.venue().to_vec(),
            orders: Orders::new(agent),
            previous: vec![None; n],
            funding: Vec::new(),
            lifecycle: Vec::new(),
        }
    }

    fn index(&self, instrument: InstrumentId) -> Option<usize> {
        self.venue.iter().position(|i| *i == instrument)
    }

    /// The funding flows of the account delivered so far, each with its
    /// funding instant: a flow enters the view only at its delayed
    /// delivery (ADR 0016 section 12, XM5-14b).
    #[must_use]
    pub fn funding(&self) -> &[(SimTime, CcpFlow)] {
        &self.funding
    }

    /// The lifecycle events of the account delivered so far, in delivery
    /// order (XM6-23; ADR 0016 sections 12 and 17).
    #[must_use]
    pub fn lifecycle(&self) -> &[Lifecycle] {
        &self.lifecycle
    }

    /// Takes one delivered report, of either lockstep host.
    pub fn absorb<R>(&mut self, report: &R)
    where
        for<'a> ViewReport: From<&'a R>,
    {
        let report = ViewReport::from(report);
        let output = match report {
            ViewReport::Order(output) => output,
            ViewReport::Funding { t, flow } => {
                self.funding.push((t, flow));
                return;
            }
            ViewReport::Lifecycle(event) => {
                // A settlement or exercise closes the position at its
                // delayed delivery (ADR 0016 section 12): the view's book of
                // that instrument is flat from here, and a later fill on it
                // is ignored. Positions an ADL closes arrive as `AdlClose`
                // execution reports, and the fills of a `ReduceOnly` pass's
                // liquidation orders as `Fill` execution reports, routed by
                // account; the liquidation records themselves change no book.
                if let Lifecycle::Settlement { instrument, .. } = &event
                    && let Some(i) = self.index(*instrument)
                {
                    self.books[i].lots = 0;
                    self.books[i].avg_ticks = Decimal::ZERO;
                    self.books[i].settled = true;
                }
                self.lifecycle.push(event);
                return;
            }
            ViewReport::Marks(..)
            | ViewReport::Listed(_)
            | ViewReport::Expired(_)
            // Public trades (XM6-17b0) are not part of the M4-01
            // observation; the view ignores them.
            | ViewReport::Trades(_) => return,
        };
        let output = &output;
        self.orders.absorb(output);
        match output {
            CoreOutput::Fill(fill) => {
                if let Some(i) = self.index(fill.instrument)
                    && !self.books[i].settled
                {
                    let book = &mut self.books[i];
                    let lots = i128::from(fill.qty.0);
                    let signed = if fill.side == Side::Buy { lots } else { -lots };
                    let before = book.lots;
                    let after = before.saturating_add(signed);
                    let price = Decimal::from(fill.price.0);
                    if after == 0 {
                        book.avg_ticks = Decimal::ZERO;
                    } else if before == 0 || before.signum() != after.signum() {
                        book.avg_ticks = price;
                    } else if after.abs() > before.abs() {
                        let held = Decimal::from(before.abs());
                        let added = Decimal::from(signed.abs());
                        book.avg_ticks = book
                            .avg_ticks
                            .checked_mul(held)
                            .and_then(|c| c.checked_add(price.checked_mul(added)?))
                            .and_then(|c| c.checked_div(Decimal::from(after.abs())))
                            .unwrap_or(book.avg_ticks);
                    }
                    book.lots = after;
                    book.fills = book.fills.saturating_add(1);
                }
            }
            CoreOutput::AdlClose(adl) => {
                if let Some(i) = self.index(adl.instrument) {
                    self.books[i].lots = i128::from(adl.position);
                    if adl.position == 0 {
                        self.books[i].avg_ticks = Decimal::ZERO;
                    }
                }
            }
            _ => {}
        }
    }

    /// The signed lots of profile instrument `i` the view holds, from its
    /// delivered fills, ADL closes and settlements.
    #[must_use]
    pub fn lots(&self, i: usize) -> Option<i128> {
        self.books.get(i).map(|b| b.lots)
    }

    /// The rejects delivered so far.
    #[must_use]
    pub const fn rejects(&self) -> u64 {
        self.orders.rejects()
    }

    /// The position of profile instrument `i` in base units.
    fn position(&self, profile: &Profile, i: usize) -> Decimal {
        let lot = profile.instruments()[i].lot_size;
        Decimal::from_i128_with_scale(self.books[i].lots, 0)
            .checked_mul(lot)
            .unwrap_or(Decimal::ZERO)
    }

    /// The observation inputs of every profile instrument as of a decision
    /// delivery (ADR 0016 section 4): the feed snapshot of the delivery and
    /// this view. `step` is the agent's decisions before this one.
    #[must_use]
    pub fn observations(
        &self,
        profile: &Profile,
        feed: &Feed,
        t: SimTime,
        step: u64,
    ) -> Vec<(Observation, Option<PreviousRow>)> {
        (0..self.venue.len())
            .map(|i| {
                let top = feed.top(self.venue[i]);
                let (row, bid, bid_lots, ask, ask_lots) = match (top.bid, top.ask) {
                    (Some((b, bl)), Some((a, al))) => {
                        match (u64::try_from(b.0), u64::try_from(a.0)) {
                            (Ok(b), Ok(a)) => (Some(step), b, bl.0, a, al.0),
                            _ => (None, 0, 0, 0, 0),
                        }
                    }
                    _ => (None, 0, 0, 0, 0),
                };
                let book = &self.books[i];
                let position = self.position(profile, i);
                let avg_entry = if book.lots == 0 {
                    Decimal::ZERO
                } else {
                    book.avg_ticks
                        .checked_mul(profile.instruments()[i].tick_size)
                        .unwrap_or(Decimal::ZERO)
                };
                let open = self.orders.open_on(i);
                let awaiting = self.orders.unanswered_on(i);
                (
                    Observation {
                        row,
                        ts_ns: t.0,
                        bid,
                        bid_lots,
                        ask,
                        ask_lots,
                        position,
                        avg_entry,
                        delivered_fills: book.fills,
                        delivered_local_rejects: 0,
                        open_orders: u64::try_from(open).unwrap_or(u64::MAX),
                        awaiting_cancel_outcome: u64::try_from(awaiting).unwrap_or(u64::MAX),
                        step,
                        status: Status::Running,
                        rejected: [0; 8],
                    },
                    self.previous[i],
                )
            })
            .collect()
    }

    /// Keeps the rows of `inputs` as the feature memory.
    pub fn remember(&mut self, inputs: &[(Observation, Option<PreviousRow>)]) {
        for (slot, (obs, _)) in self.previous.iter_mut().zip(inputs) {
            *slot = PreviousRow::of(obs).or(*slot);
        }
    }

    /// The commands of `action` for one decision, with the remembered
    /// cancels now due, under `max_commands` (ADR 0016 section 5). The
    /// bookkeeping moves as the commands are submitted.
    pub fn map(
        &mut self,
        profile: &Profile,
        feed: &Feed,
        action: &InstrumentAction,
        max_commands: u64,
    ) -> MappingInfo {
        let mut info = MappingInfo::default();
        let n = self.venue.len();
        // Per instrument: cancels, then bid, then ask.
        let mut cancels: Vec<Vec<OrderId>> = vec![Vec::new(); n];
        let mut bids: Vec<Option<Planned>> = vec![None; n];
        let mut asks: Vec<Option<Planned>> = vec![None; n];
        let i = action.instrument;
        let space = &profile.instruments()[i];
        let top = feed.top(self.venue[i]);
        let size = |s: usize| space.sizes_lots.get(s).copied().map(Lots);
        let price = |side: Side, offset: usize| {
            let offsets = match side {
                Side::Buy => &space.bid_offsets_ticks,
                Side::Sell => &space.ask_offsets_ticks,
            };
            offsets
                .get(offset)
                .and_then(|o| mid_offset_price(&top, side, *o))
        };
        let mut quote = |orders: &mut Orders<usize>, side: Side, offset: usize, lots: usize| {
            orders
                .quote(i, side, price(side, offset), size(lots))
                .unwrap_or_else(|_| {
                    info.skipped_quote = info.skipped_quote.saturating_add(1);
                    None
                })
        };
        match action.action {
            RlAction::Quote {
                bid,
                ask,
                bid_size,
                ask_size,
            } => {
                bids[i] = quote(&mut self.orders, Side::Buy, bid, bid_size);
                asks[i] = quote(&mut self.orders, Side::Sell, ask, ask_size);
            }
            RlAction::OneSided { side, offset, size } => {
                let (own, other) = match side {
                    QuoteSide::Bid => (Side::Buy, Side::Sell),
                    QuoteSide::Ask => (Side::Sell, Side::Buy),
                };
                cancels[i].extend(self.orders.known_on(i, Some(other)));
                self.orders.remember_cancels(i, Some(other));
                let planned = quote(&mut self.orders, own, offset, size);
                if own == Side::Buy {
                    bids[i] = planned;
                } else {
                    asks[i] = planned;
                }
            }
            RlAction::Cancel => {
                cancels[i].extend(self.orders.known_on(i, None));
                self.orders.remember_cancels(i, None);
            }
            RlAction::Hedge { size: s } => {
                cancels[i].extend(self.orders.known_on(i, None));
                // The hedge reduces the agent's known net position across the
                // profile, in base units, with a marketable limit at the
                // observed touch.
                let net = (0..n).fold(Decimal::ZERO, |acc, k| {
                    acc.checked_add(self.position(profile, k)).unwrap_or(acc)
                });
                let side = if net > Decimal::ZERO {
                    Some(Side::Sell)
                } else if net < Decimal::ZERO {
                    Some(Side::Buy)
                } else {
                    None
                };
                let max = usize::from(space.max_orders);
                let planned = side.and_then(|side| {
                    let touch = match side {
                        Side::Sell => top.bid,
                        Side::Buy => top.ask,
                    };
                    let (p, _) = touch?;
                    let q = size(s)?;
                    // As M4-01, a hedge never takes the position past flat:
                    // one larger than the known net position is not sent.
                    let base = Decimal::from(q.0).checked_mul(space.lot_size)?;
                    if base > net.abs() {
                        return None;
                    }
                    (self.orders.side_count(i, side) < max && self.orders.pending_on(i, side) == 0)
                        .then_some(Planned::New(
                            side,
                            OrderKind::Limit {
                                price: p,
                                tif: Tif::Ioc,
                            },
                            q,
                        ))
                });
                info.skipped_hedge = planned.is_none();
                match planned {
                    Some(Planned::New(Side::Buy, ..)) => bids[i] = planned,
                    _ => asks[i] = planned,
                }
            }
            // Hold sends nothing.
            RlAction::Hold => {}
            // Every other kind is refused before mapping ([`mapped`]): the
            // environment returns a typed error and submits nothing.
            _ => {}
        }
        // Remembered cancels now due, in their instrument's cancels.
        for (order, k) in self.orders.due() {
            if !cancels[k].contains(&order) {
                cancels[k].push(order);
            }
        }
        // Submission order, then the drop rule.
        let mut plan: Vec<(usize, Planned)> = Vec::new();
        for k in 0..n {
            for order in &cancels[k] {
                plan.push((k, Planned::Cancel(*order)));
            }
            plan.extend(bids[k].map(|p| (k, p)));
            plan.extend(asks[k].map(|p| (k, p)));
        }
        let venue = &self.venue;
        let (commands, dropped) = self.orders.submit(plan, max_commands, |k| venue[k]);
        info.commands = commands;
        info.dropped = dropped;
        info
    }
}

/// True for the kinds the mapping implements: hold, quote, one sided,
/// cancel and hedge (ADR 0016 section 5). `Profile::new` refuses the
/// expiring quote and the hedge in a second instrument; a kind added to
/// market-maker-rs later is refused here until it is mapped.
#[must_use]
pub const fn mapped(action: &RlAction) -> bool {
    matches!(
        action,
        RlAction::Hold
            | RlAction::Quote { .. }
            | RlAction::OneSided { .. }
            | RlAction::Cancel
            | RlAction::Hedge { .. }
    )
}
