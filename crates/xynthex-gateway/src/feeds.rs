//! The hub's released feed views (`docs/design/gateway.md` 6.2, 13.2;
//! XM4-09) and the held collateral views (13.8.4, I29).
//!
//! For each declared external feed the hub keeps the outputs it has read
//! in `Committed` notices that belong to the feed (the same [`FeedFilter`]
//! as the driver's schedule), and at each `Release { feed, seq, t }` it
//! applies those of every input up to `seq` to the feed's view and
//! publishes the difference to the feed's subscribers: definitions and
//! status changes first, then one book delta per changed instrument with
//! the resulting quantities, every trade, the changed marks, funding
//! records and reference values, and one release end.
//!
//! **No bypass (I19).** Everything a subscriber receives, snapshots
//! included, is the view at a released `seq`, never the at-commit replica.
//!
//! **Held collateral views (I29).** A collateral view of input `s` is
//! computed at the at-commit marks, so it waits until no committed input
//! with seq at most `s` that carries outputs of the account's feed is still
//! unreleased; then every mark it used is out. The held views of an account
//! are a bounded FIFO released in seq order; an overflow drops the oldest
//! and counts it. At the seal held views are dropped, never flushed.
//!
//! The counters `instSeq`, `defSeq` and `refSeq` count messages, so they
//! depend on the feed's release schedule (taped through `t` and its
//! `LAT_MD` stream) and not on subscribers. Nothing here reaches a record,
//! an ingress item or a hash.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use xynthex_core::funding::FundingRecord;
use xynthex_core::ledger::collateral::{CollateralView, MarginParams, Prices, position_margin_of};
use xynthex_core::ledger::{
    LedgerInput, Legs, Position, PositionSide, Side as LedgerSide, apply_adl_to_position,
    apply_to_position,
};
use xynthex_core::orders::Side;
use xynthex_core::outputs::{CoreOutput, Trade};
use xynthex_core::reference::{Fixing, IndexEvent, MarkEvent};
use xynthex_core::router::InstrumentStatus;
use xynthex_core::venue::{ForwardEvent, VenueOutput};
use xynthex_driver::external::{ExternalFeedSpec, FeedFilter};
use xynthex_types::{
    AccountId, CashQuantum, Decimal, InstrumentId, InstrumentKind, Lots, SimTime, Ticks,
    ValidatedSpec, round_flow,
};

use crate::outbound::{Outbound, OutboundState};
use crate::queues::{Queue, Queues};

/// The default number of trades kept per instrument (13.2 `trades_kept`).
pub const TRADES_KEPT: usize = 1_000;
/// The default held collateral views per account (13.8.4
/// `collateral_held`).
pub const COLLATERAL_HELD: usize = 64;

/// The most subscribers one feed keeps: a subscribe
/// beyond it is refused with [`SubscribeRefused::Full`]. Closed and dropped
/// queues are pruned first, so only live connections count.
pub const MAX_SUBSCRIBERS: usize = 1_024;

/// The most account view connections one account keeps, for its held
/// views and for its records each: a
/// connection beyond it is refused, its queue closed. Closed queues are
/// pruned first.
pub const MAX_ACCOUNT_VIEWS: usize = 16;

/// Why a feed subscription was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscribeRefused {
    /// No declared feed has this id.
    UnknownFeed,
    /// The feed has [`MAX_SUBSCRIBERS`] live subscribers.
    Full,
}

/// One released market data message (protocol neutral; the edges render
/// it). `feed_seq` is the release's `seq`, `release_t` its instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdMessage {
    /// A new instrument; it implies an empty book at `instSeq` 0.
    Definition {
        /// Per feed, definitions and status changes.
        def_seq: u64,
        /// The time of the input that listed it.
        event_t: SimTime,
        /// Its spec.
        spec: ValidatedSpec,
    },
    /// An instrument's status changed.
    Status {
        /// As for a definition.
        def_seq: u64,
        /// The time of the input that changed it.
        event_t: SimTime,
        /// The instrument.
        instrument: InstrumentId,
        /// Its status now.
        status: InstrumentStatus,
    },
    /// Every level of one book touched since the previous release, with the
    /// resulting quantity (0 removes the level). Changes that cancel out
    /// leave an entry equal to what the client has, or a 0 for a level it
    /// never had.
    BookDelta {
        /// Per (feed, instrument).
        inst_seq: u64,
        /// The instrument.
        instrument: InstrumentId,
        /// `(side, price, qty)`: every changed bid, then every changed
        /// ask, each in ascending price.
        levels: Vec<(Side, Ticks, Lots)>,
        /// The orders of each entry of `levels`, in the same order
        /// (ADR 0032).
        queues: Vec<Queue>,
    },
    /// One trade, in output order.
    Trade {
        /// Per (feed, instrument).
        inst_seq: u64,
        /// The time of its input.
        event_t: SimTime,
        /// The trade.
        trade: Trade,
    },
    /// The last mark of an instrument, when it changed.
    Mark {
        /// Per (feed, instrument).
        inst_seq: u64,
        /// The time of its input.
        event_t: SimTime,
        /// The mark.
        mark: MarkEvent,
        /// The instrument's open interest in lots at this release (XM8-14):
        /// the sum of the long positions, from the fills, ADL closes and
        /// settlements of the inputs released. `None` for spot.
        open_interest: Option<u64>,
    },
    /// The last funding record of an instrument, when it changed.
    Funding {
        /// Per (feed, instrument).
        inst_seq: u64,
        /// The time of its input.
        event_t: SimTime,
        /// The record.
        funding: FundingRecord,
    },
    /// The index, when it changed.
    Index {
        /// Per feed, reference messages.
        ref_seq: u64,
        /// The time of its input.
        event_t: SimTime,
        /// The value.
        index: IndexEvent,
    },
    /// An option expiry's forward, when it changed.
    Forward {
        /// Per feed.
        ref_seq: u64,
        /// The time of its input.
        event_t: SimTime,
        /// The forward.
        forward: ForwardEvent,
    },
    /// A fixing of an open settlement window.
    Fixing {
        /// Per feed.
        ref_seq: u64,
        /// The time of its input.
        event_t: SimTime,
        /// The fixing.
        fixing: Fixing,
    },
    /// An expiry's settlement price (price only).
    Settlement {
        /// Per feed.
        ref_seq: u64,
        /// The time of its input.
        event_t: SimTime,
        /// The expiry.
        expiry: SimTime,
        /// `A_T`.
        price: Decimal,
    },
    /// The run is sealed: nothing follows. Sent once to every subscriber
    /// of the feed, after the last release it saw; unreleased market data
    /// never goes out after the end (13.8.4).
    Sealed {
        /// The last released `seq` (0 if none).
        feed_seq: u64,
        /// The last release instant, if any.
        release_t: Option<SimTime>,
    },
    /// The end of one release.
    ReleaseEnd {
        /// The release's `seq`.
        feed_seq: u64,
        /// The release instant.
        release_t: SimTime,
    },
}

/// A message to an account view connection: a held collateral view, with
/// its own `seq` and `t` (13.8.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldCollateral {
    /// The input that produced it.
    pub seq: u64,
    /// Its time.
    pub t: SimTime,
    /// The view.
    pub view: CollateralView,
    /// Each position's `(instrument, im, mm)` under the M2 rule, from the
    /// positions, index and marks committed when the core computed the
    /// view (XM8-16); a position with no margin (spot, a long option) is
    /// left out. Empty under the scenario rule, which margins the account
    /// as one portfolio.
    pub margins: Vec<(InstrumentId, i128, i128)>,
    /// Each open position's economics at the same point (ADR 0024), a
    /// hedged account's by leg (ADR 0028): the ledger's counters, the entry price, the unrealised PnL at the last
    /// mark and, for an option, what its Greeks are priced at (they are
    /// priced only when asked for), by instrument.
    pub positions: Vec<crate::positions::PositionEconomics>,
    /// Every spec known at the same point, shared: what a connection that
    /// asked for Greeks prices the rows from, off the hub thread.
    pub specs: Arc<BTreeMap<InstrumentId, ValidatedSpec>>,
    /// The counters of the instruments the account holds no position in
    /// at the same point (QA N55): with the rows of `positions`, all the
    /// account realised, paid in fees and received in funding this run.
    pub closed: ClosedTotals,
}

/// The ledger's counters summed over an account's positions closed in the
/// run: by a fill, an auto-deleveraging close or an expiry. One carried
/// from the previous run counts from its carried basis, as the ledger does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClosedTotals {
    /// Realised PnL before fees and funding, quanta.
    pub realised: i128,
    /// Fees, quanta (negative for net rebates).
    pub fees: i128,
    /// Funding received, quanta (negative if paid).
    pub funding: i128,
}

impl ClosedTotals {
    const fn add(&mut self, p: &Position) {
        self.realised = self.realised.saturating_add(p.realised);
        self.fees = self.fees.saturating_add(p.fees);
        self.funding = self.funding.saturating_add(p.funding);
    }
}

/// One instrument in a feed view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentView {
    /// Its definition.
    pub spec: ValidatedSpec,
    /// Its status.
    pub status: InstrumentStatus,
    /// Its book, full depth.
    pub levels: BTreeMap<(Side, Ticks), Lots>,
    /// The orders of each level of `levels` (ADR 0032).
    pub queues: BTreeMap<(Side, Ticks), Queue>,
    /// Its last mark.
    pub mark: Option<MarkEvent>,
    /// Its open interest in lots at the last release; `None` for spot.
    pub open_interest: Option<u64>,
    /// Its last funding record.
    pub funding: Option<FundingRecord>,
    /// Its last trades, oldest first.
    pub trades: VecDeque<Trade>,
    /// Its message counter.
    pub inst_seq: u64,
}

/// The state of a feed at its last release (13.2), what a snapshot shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewState {
    /// The last released `seq`, 0 before the first release.
    pub feed_seq: u64,
    /// The last release instant.
    pub release_t: Option<SimTime>,
    /// Every instrument the feed has defined.
    pub instruments: BTreeMap<InstrumentId, InstrumentView>,
    /// The last index.
    pub index: Option<IndexEvent>,
    /// The last forward of each option expiry.
    pub forwards: BTreeMap<SimTime, ForwardEvent>,
    /// The fixings of each open expiry, in order; dropped at its
    /// settlement.
    pub fixings: BTreeMap<SimTime, Vec<Fixing>>,
    /// The settlement price of each settled expiry.
    pub settlements: BTreeMap<SimTime, Decimal>,
    /// Definitions and status changes so far.
    pub def_seq: u64,
    /// Reference messages so far.
    pub ref_seq: u64,
}

/// An output read and not released; a `Level` with its queue.
type Kept = (VenueOutput, Option<Queue>);
/// The levels of one book that a release changes, each with its queue.
type Changed = BTreeMap<(Side, Ticks), (Lots, Queue)>;

/// A position change of one input, for the open interest (XM8-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OiChange {
    /// A fill: the signed lots.
    Delta(InstrumentId, AccountId, i64),
    /// An ADL close: the position after.
    Set(InstrumentId, AccountId, i64),
    /// A settlement: every position of the instrument is closed.
    Clear(InstrumentId),
}

/// One feed: the filter, the outputs read and not released, the view, and
/// its subscribers.
#[derive(Debug)]
pub struct FeedView {
    id: u32,
    filter: FeedFilter,
    /// The outputs read and not released, each `Level` with its queue.
    pending: VecDeque<(u64, SimTime, Vec<Kept>)>,
    /// The queues at the last committed input: never served, only what
    /// `pending` took of them.
    queues: Queues,
    /// Position changes of the feed's instruments, by input, not released
    /// yet (XM8-14). Kept apart from `pending`, which also drives the hold
    /// of collateral views (I29): an input with only private outputs
    /// must not delay them.
    oi_pending: VecDeque<(u64, SimTime, Vec<OiChange>)>,
    /// Released positions by instrument and account, in lots.
    positions: BTreeMap<(InstrumentId, AccountId), i64>,
    state: ViewState,
    trades_kept: usize,
    subscribers: Vec<Outbound<Arc<MdMessage>>>,
    /// The `Sealed` message once the run is sealed: a later subscriber
    /// gets it at once.
    sealed: Option<Arc<MdMessage>>,
    /// The snapshot of the last release, shared by every subscriber and
    /// view request until the next release.
    snapshot: Option<Arc<ViewState>>,
}

impl FeedView {
    /// The view of feed `spec`.
    #[must_use]
    pub fn new(spec: &ExternalFeedSpec, trades_kept: usize) -> Self {
        Self {
            id: spec.id,
            filter: FeedFilter::new(&spec.set),
            pending: VecDeque::new(),
            queues: Queues::default(),
            oi_pending: VecDeque::new(),
            positions: BTreeMap::new(),
            state: ViewState::default(),
            trades_kept,
            subscribers: Vec::new(),
            sealed: None,
            snapshot: None,
        }
    }

    /// The feed's id.
    #[must_use]
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// The view at the last release: the only market data the hub serves.
    #[must_use]
    pub const fn state(&self) -> &ViewState {
        &self.state
    }

    /// The view at the last release as one shared snapshot: built once per
    /// release, then handed out by reference.
    pub fn snapshot(&mut self) -> Arc<ViewState> {
        Arc::clone(
            self.snapshot
                .get_or_insert_with(|| Arc::new(self.state.clone())),
        )
    }

    /// The first committed input whose feed outputs are not released yet.
    #[must_use]
    pub fn oldest_pending(&self) -> Option<u64> {
        self.pending.front().map(|(seq, ..)| *seq)
    }

    /// Reads input `seq`'s outputs: keeps those that belong to the feed.
    pub fn on_committed<'a>(
        &mut self,
        seq: u64,
        t: SimTime,
        outputs: impl IntoIterator<Item = &'a VenueOutput>,
    ) {
        let mut mine: Vec<Kept> = Vec::new();
        let mut oi: Vec<OiChange> = Vec::new();
        for o in outputs {
            let admitted = self.filter.admit(o);
            // The orders of another feed's instruments are never entered.
            let queue = match o {
                VenueOutput::Core(CoreOutput::Accepted { instrument, .. })
                    if !self.filter.members().contains(instrument) =>
                {
                    None
                }
                VenueOutput::Core(CoreOutput::Level(_)) if !admitted => None,
                VenueOutput::Core(c) => self.queues.apply(c),
                _ => None,
            };
            if admitted {
                mine.push((o.clone(), queue));
            }
            let member = |id: InstrumentId| self.filter.members().contains(&id);
            match o {
                VenueOutput::Core(CoreOutput::Fill(f)) if member(f.instrument) => {
                    let lots = i64::try_from(f.qty.0).unwrap_or(i64::MAX);
                    let delta = match f.side {
                        Side::Buy => lots,
                        Side::Sell => -lots,
                    };
                    oi.push(OiChange::Delta(f.instrument, f.account, delta));
                }
                VenueOutput::Core(CoreOutput::AdlClose(a)) if member(a.instrument) => {
                    oi.push(OiChange::Set(a.instrument, a.account, a.position));
                }
                // A carried position (ADR 0026): its longs count.
                VenueOutput::Carried(c) if member(c.instrument) => {
                    oi.push(OiChange::Set(c.instrument, c.account, c.q));
                }
                VenueOutput::Expiry(e) => {
                    for s in &e.settlements {
                        if member(s.instrument) {
                            oi.push(OiChange::Clear(s.instrument));
                        }
                    }
                }
                _ => {}
            }
        }
        if !mine.is_empty() {
            self.pending.push_back((seq, t, mine));
        }
        if !oi.is_empty() {
            self.oi_pending.push_back((seq, t, oi));
        }
    }

    /// Adds a subscriber between two releases, and returns the snapshot it
    /// starts from: the view at the last release (I19). Its next message
    /// for an instrument has `instSeq = snapshot + 1`.
    ///
    /// Closed and dropped queues are pruned first.
    /// After the seal the queue gets [`MdMessage::Sealed`] at once and is
    /// not kept.
    ///
    /// # Errors
    ///
    /// [`SubscribeRefused::Full`] at [`MAX_SUBSCRIBERS`] live subscribers.
    pub fn subscribe(
        &mut self,
        queue: Outbound<Arc<MdMessage>>,
    ) -> Result<Arc<ViewState>, SubscribeRefused> {
        self.subscribers
            .retain(|q| q.state() == OutboundState::Open);
        if let Some(sealed) = &self.sealed {
            let _ = queue.try_push(Arc::clone(sealed));
            return Ok(self.snapshot());
        }
        if self.subscribers.len() >= MAX_SUBSCRIBERS {
            return Err(SubscribeRefused::Full);
        }
        self.subscribers.push(queue);
        Ok(self.snapshot())
    }

    /// Drops closed and dropped subscribers now.
    pub fn prune(&mut self) {
        self.subscribers
            .retain(|q| q.state() == OutboundState::Open);
    }

    /// Live subscribers.
    #[must_use]
    pub fn subscribers(&self) -> usize {
        self.subscribers.len()
    }

    /// At the seal: every subscriber gets [`MdMessage::Sealed`] with the
    /// last release, and the feed takes no more subscribers' traffic.
    pub fn seal(&mut self) {
        let m = Arc::new(MdMessage::Sealed {
            feed_seq: self.state.feed_seq,
            release_t: self.state.release_t,
        });
        for q in &self.subscribers {
            let _ = q.try_push(Arc::clone(&m));
        }
        self.subscribers.clear();
        self.pending.clear();
        self.oi_pending.clear();
        self.sealed = Some(m);
    }

    /// The release of the feed up to `seq` at `release_t`: applies every
    /// pending input up to `seq`, publishes the difference, and returns
    /// the messages.
    pub fn release(&mut self, seq: u64, release_t: SimTime) -> Vec<Arc<MdMessage>> {
        self.snapshot = None;
        let mut defs: Vec<MdMessage> = Vec::new();
        let mut books: BTreeMap<InstrumentId, Changed> = BTreeMap::new();
        let mut trades: Vec<(SimTime, Trade)> = Vec::new();
        let mut marks: BTreeMap<InstrumentId, (SimTime, MarkEvent)> = BTreeMap::new();
        let mut fundings: BTreeMap<InstrumentId, (SimTime, FundingRecord)> = BTreeMap::new();
        let mut refs: Vec<(SimTime, RefChange)> = Vec::new();
        let st = &mut self.state;
        while self.pending.front().is_some_and(|(s, ..)| *s <= seq) {
            let Some((_, t, outputs)) = self.pending.pop_front() else {
                break;
            };
            for (out, queue) in outputs {
                match out {
                    VenueOutput::Listed(spec, ..) => {
                        let id = spec.spec().id;
                        if st.instruments.contains_key(&id) {
                            continue;
                        }
                        st.instruments.insert(
                            id,
                            InstrumentView {
                                spec: spec.clone(),
                                status: InstrumentStatus::Active,
                                levels: BTreeMap::new(),
                                queues: BTreeMap::new(),
                                mark: None,
                                open_interest: (!matches!(
                                    spec.spec().kind,
                                    xynthex_types::InstrumentKind::Spot
                                ))
                                .then_some(0),
                                funding: None,
                                trades: VecDeque::new(),
                                inst_seq: 0,
                            },
                        );
                        st.def_seq += 1;
                        defs.push(MdMessage::Definition {
                            def_seq: st.def_seq,
                            event_t: t,
                            spec,
                        });
                    }
                    VenueOutput::Core(CoreOutput::Level(d)) => {
                        if let Some(inst) = st.instruments.get_mut(&d.instrument) {
                            let key = (d.side, d.price);
                            let queue = queue.unwrap_or_default();
                            if d.qty.0 == 0 {
                                inst.levels.remove(&key);
                                inst.queues.remove(&key);
                            } else {
                                inst.levels.insert(key, d.qty);
                                inst.queues.insert(key, Arc::clone(&queue));
                            }
                            books
                                .entry(d.instrument)
                                .or_default()
                                .insert(key, (d.qty, queue));
                        }
                    }
                    VenueOutput::Core(CoreOutput::Trade(trade)) => {
                        if let Some(inst) = st.instruments.get_mut(&trade.instrument) {
                            inst.trades.push_back(trade);
                            while inst.trades.len() > self.trades_kept {
                                inst.trades.pop_front();
                            }
                            trades.push((t, trade));
                        }
                    }
                    VenueOutput::Mark(m) => {
                        marks.insert(m.instrument, (t, m));
                    }
                    VenueOutput::Funding(f) => {
                        fundings.insert(f.instrument, (t, f));
                    }
                    VenueOutput::Index(i) => refs.push((t, RefChange::Index(i))),
                    VenueOutput::Forward(f) => refs.push((t, RefChange::Forward(f))),
                    VenueOutput::Fixing(f) => refs.push((t, RefChange::Fixing(f))),
                    VenueOutput::Expiry(e) => {
                        refs.push((t, RefChange::Settlement(e.expiry, e.price)));
                        for s in &e.settlements {
                            if let Some(inst) = st.instruments.get_mut(&s.instrument)
                                && inst.status != InstrumentStatus::Expired
                            {
                                inst.status = InstrumentStatus::Expired;
                                st.def_seq += 1;
                                defs.push(MdMessage::Status {
                                    def_seq: st.def_seq,
                                    event_t: t,
                                    instrument: s.instrument,
                                    status: InstrumentStatus::Expired,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        // Open interest (XM8-14): the position changes of every input up to
        // `seq`, never later ones, so it is never ahead of the release.
        // Only instruments with an open interest (not spot) are tracked, and
        // only a change of an instrument's total republishes its mark.
        let mut touched: BTreeMap<InstrumentId, SimTime> = BTreeMap::new();
        while self.oi_pending.front().is_some_and(|(s, ..)| *s <= seq) {
            let Some((_, t, changes)) = self.oi_pending.pop_front() else {
                break;
            };
            for change in changes {
                let id = match change {
                    OiChange::Delta(id, ..) | OiChange::Set(id, ..) | OiChange::Clear(id) => id,
                };
                if st
                    .instruments
                    .get(&id)
                    .is_none_or(|i| i.open_interest.is_none())
                {
                    continue;
                }
                match change {
                    OiChange::Delta(_, account, delta) => {
                        let q = self.positions.entry((id, account)).or_default();
                        *q = q.saturating_add(delta);
                    }
                    OiChange::Set(_, account, q) => {
                        self.positions.insert((id, account), q);
                    }
                    OiChange::Clear(_) => {
                        self.positions.retain(|(i, _), _| *i != id);
                    }
                }
                touched.insert(id, t);
            }
        }
        let mut oi_changed: BTreeMap<InstrumentId, SimTime> = BTreeMap::new();
        for (id, t) in touched {
            let total: i64 = self
                .positions
                .range((id, AccountId(0))..=(id, AccountId(u32::MAX)))
                .map(|(_, q)| (*q).max(0))
                .fold(0_i64, i64::saturating_add);
            let total = Some(u64::try_from(total).unwrap_or(0));
            if let Some(inst) = st.instruments.get_mut(&id)
                && inst.open_interest != total
            {
                inst.open_interest = total;
                oi_changed.insert(id, t);
            }
        }
        let mut out: Vec<MdMessage> = defs;
        for (id, changed) in books {
            let Some(inst) = st.instruments.get_mut(&id) else {
                continue;
            };
            inst.inst_seq += 1;
            let mut changed: Vec<_> = changed.into_iter().collect();
            changed.sort_by_key(|((s, p), _)| (matches!(s, Side::Sell), *p));
            let (levels, queues) = changed
                .into_iter()
                .map(|((s, p), (q, queue))| ((s, p, q), queue))
                .unzip();
            out.push(MdMessage::BookDelta {
                inst_seq: inst.inst_seq,
                instrument: id,
                levels,
                queues,
            });
        }
        for (t, trade) in trades {
            if let Some(inst) = st.instruments.get_mut(&trade.instrument) {
                inst.inst_seq += 1;
                out.push(MdMessage::Trade {
                    inst_seq: inst.inst_seq,
                    event_t: t,
                    trade,
                });
            }
        }
        // A mark goes when it changed, or when the open interest of a
        // marked instrument did (the mark repeated, with its own time).
        let mut published_oi: BTreeMap<InstrumentId, Option<u64>> = BTreeMap::new();
        for (id, (t, mark)) in &marks {
            if let Some(inst) = st.instruments.get_mut(id)
                && (inst.mark != Some(*mark) || oi_changed.contains_key(id))
            {
                inst.mark = Some(*mark);
                inst.inst_seq += 1;
                published_oi.insert(*id, inst.open_interest);
                out.push(MdMessage::Mark {
                    inst_seq: inst.inst_seq,
                    event_t: *t,
                    mark: *mark,
                    open_interest: inst.open_interest,
                });
            }
        }
        for id in oi_changed.keys() {
            if published_oi.contains_key(id) || marks.contains_key(id) {
                continue;
            }
            if let Some(inst) = st.instruments.get_mut(id)
                && let Some(mark) = inst.mark
                && inst.open_interest.is_some()
            {
                inst.inst_seq += 1;
                out.push(MdMessage::Mark {
                    inst_seq: inst.inst_seq,
                    event_t: mark.t,
                    mark,
                    open_interest: inst.open_interest,
                });
            }
        }
        for (id, (t, funding)) in fundings {
            if let Some(inst) = st.instruments.get_mut(&id)
                && inst.funding.as_ref() != Some(&funding)
            {
                inst.funding = Some(funding.clone());
                inst.inst_seq += 1;
                out.push(MdMessage::Funding {
                    inst_seq: inst.inst_seq,
                    event_t: t,
                    funding,
                });
            }
        }
        // Reference values: the last of each that changed, in a fixed order.
        let mut index: Option<(SimTime, IndexEvent)> = None;
        let mut forwards: BTreeMap<SimTime, (SimTime, ForwardEvent)> = BTreeMap::new();
        for (t, change) in refs {
            match change {
                RefChange::Index(i) => index = Some((t, i)),
                RefChange::Forward(f) => {
                    forwards.insert(f.expiry, (t, f));
                }
                RefChange::Fixing(f) => {
                    st.fixings.entry(f.expiry).or_default().push(f);
                    st.ref_seq += 1;
                    out.push(MdMessage::Fixing {
                        ref_seq: st.ref_seq,
                        event_t: t,
                        fixing: f,
                    });
                }
                RefChange::Settlement(expiry, price) => {
                    st.settlements.insert(expiry, price);
                    st.forwards.remove(&expiry);
                    // A settled expiry's fixings are done: the settlement
                    // price stands for them.
                    st.fixings.remove(&expiry);
                    st.ref_seq += 1;
                    out.push(MdMessage::Settlement {
                        ref_seq: st.ref_seq,
                        event_t: t,
                        expiry,
                        price,
                    });
                }
            }
        }
        if let Some((t, i)) = index
            && st.index != Some(i)
        {
            st.index = Some(i);
            st.ref_seq += 1;
            out.push(MdMessage::Index {
                ref_seq: st.ref_seq,
                event_t: t,
                index: i,
            });
        }
        for (expiry, (t, f)) in forwards {
            if st.settlements.contains_key(&expiry) || st.forwards.get(&expiry) == Some(&f) {
                continue;
            }
            st.forwards.insert(expiry, f);
            st.ref_seq += 1;
            out.push(MdMessage::Forward {
                ref_seq: st.ref_seq,
                event_t: t,
                forward: f,
            });
        }
        st.feed_seq = seq;
        st.release_t = Some(release_t);
        out.push(MdMessage::ReleaseEnd {
            feed_seq: seq,
            release_t,
        });
        let out: Vec<Arc<MdMessage>> = out.into_iter().map(Arc::new).collect();
        self.subscribers.retain(|q| {
            for m in &out {
                if q.try_push(Arc::clone(m)).is_err() {
                    break;
                }
            }
            q.state() == OutboundState::Open
        });
        out
    }
}

#[derive(Debug, Clone)]
enum RefChange {
    Index(IndexEvent),
    Forward(ForwardEvent),
    Fixing(Fixing),
    Settlement(SimTime, Decimal),
}

/// One point of an account's equity curve (XM8-16): the equity of the last
/// view released in a simulated second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EquityPoint {
    /// The view's time.
    pub t: SimTime,
    /// Its equity, cash quanta.
    pub equity: i128,
}

/// The points kept per account: past it the curve is thinned, every other
/// point, keeping the first (the run's start) and the last.
pub const EQUITY_POINTS: usize = 3_600;

/// The committed state an account's per-position margins and economics
/// are priced from (XM8-16; ADR 0024): the M2 rates and `c_q`, every
/// listed spec, the last index and marks, the forward and instant of each
/// option's last mark, and the ledger positions of the accounts with
/// collateral views, all as of the output being read.
#[derive(Debug, Default)]
struct Committed {
    margin: Option<(MarginParams, CashQuantum)>,
    /// Shared with the REST position answers, which price Greeks from them;
    /// written only at a listing.
    specs: Arc<BTreeMap<InstrumentId, ValidatedSpec>>,
    index: Option<Decimal>,
    marks: BTreeMap<InstrumentId, Decimal>,
    /// An option's last mark instant and the forward published with it.
    forwards: BTreeMap<InstrumentId, crate::positions::MarkForward>,
    /// The ledger's positions and counters (ECON 10.3), followed with its
    /// own functions; a flat position keeps its counters, as the ledger's.
    positions: BTreeMap<AccountId, BTreeMap<InstrumentId, Position>>,
    /// The counters of each account's positions in settled instruments,
    /// which leave `positions` at the expiry.
    settled: BTreeMap<AccountId, ClosedTotals>,
    /// The accounts in hedge mode (ADR 0028).
    hedged: BTreeSet<AccountId>,
    /// Their legs in each derivative traded since the mode was set, as the
    /// ledger's: the net positions above still set the margins, and the
    /// rows and the closed counters come from the legs.
    legs: BTreeMap<(AccountId, InstrumentId), Legs>,
}

impl Prices for Committed {
    fn index(&self) -> Decimal {
        self.index.unwrap_or(Decimal::ZERO)
    }
    fn mark(&self, instrument: InstrumentId) -> Option<Decimal> {
        self.marks.get(&instrument).copied()
    }
}

impl Committed {
    /// Follows one output, in commit order, of the accounts `tracked` lets
    /// through.
    fn on_output(&mut self, out: &VenueOutput, tracked: impl Fn(&AccountId) -> bool) {
        match out {
            VenueOutput::Listed(spec, ..) => {
                Arc::make_mut(&mut self.specs).insert(spec.spec().id, spec.clone());
            }
            VenueOutput::Index(e) => self.index = Some(e.value),
            VenueOutput::Mark(m) => {
                self.marks.insert(m.instrument, m.value);
                // A mark with no forward prices no Greeks: the last
                // forward never pairs with a later mark.
                match m.forward {
                    Some(f) => self.forwards.insert(
                        m.instrument,
                        crate::positions::MarkForward {
                            t: m.t,
                            forward: f.value,
                        },
                    ),
                    None => self.forwards.remove(&m.instrument),
                };
            }
            VenueOutput::Core(CoreOutput::Fill(f)) if tracked(&f.account) => {
                let spec = self.specs.get(&f.instrument);
                let pos = self
                    .positions
                    .entry(f.account)
                    .or_default()
                    .entry(f.instrument)
                    .or_default();
                let side = match f.side {
                    Side::Buy => LedgerSide::Buy,
                    Side::Sell => LedgerSide::Sell,
                };
                let mut next = *pos;
                let applied = spec.and_then(|spec| {
                    let r = apply_to_position(&mut next, side, f.price, f.qty, spec).ok()?;
                    next.realised = next.realised.checked_add(r)?;
                    next.fees = next.fees.checked_add(f.fee)?;
                    Some(())
                });
                if applied.is_some() {
                    *pos = next;
                } else {
                    // An unknown spec or an overflow the ledger would have
                    // refused: the lots still follow, for the margins.
                    let lots = i64::try_from(f.qty.0).unwrap_or(i64::MAX);
                    pos.q = match f.side {
                        Side::Buy => pos.q.saturating_add(lots),
                        Side::Sell => pos.q.saturating_sub(lots),
                    };
                }
                if self.hedged.contains(&f.account)
                    && let Some(spec) = spec
                    && derivative(spec)
                {
                    let held = self.legs.entry((f.account, f.instrument)).or_default();
                    let mut legs = *held;
                    if legs
                        .apply_fill(f.leg, side, f.price, f.qty, f.fee, spec)
                        .is_ok()
                    {
                        *held = legs;
                    }
                }
            }
            VenueOutput::Core(CoreOutput::AdlClose(a)) if tracked(&a.account) => {
                let pos = self
                    .positions
                    .entry(a.account)
                    .or_default()
                    .entry(a.instrument)
                    .or_default();
                let mut next = *pos;
                let net = pos.q;
                if apply_adl_to_position(&mut next, a.lots.0, a.cash).is_ok() {
                    *pos = next;
                }
                pos.q = a.position;
                if let Some(held) = self.legs.get_mut(&(a.account, a.instrument)) {
                    let mut legs = *held;
                    if legs.apply_adl(net, a.lots.0, a.cash).is_ok() {
                        *held = legs;
                    }
                }
            }
            // The legs of a hedged account carried with its net positions
            // (ADR 0028).
            VenueOutput::CarriedLegs(c) if tracked(&c.account) => {
                let leg = |(q, basis)| Position {
                    q,
                    basis,
                    ..Position::default()
                };
                // A matched pair has no net position to carry: its flat
                // entry stands for it, as after its fills.
                self.positions
                    .entry(c.account)
                    .or_default()
                    .entry(c.instrument)
                    .or_default();
                self.legs.insert(
                    (c.account, c.instrument),
                    Legs {
                        long: leg(c.long),
                        short: leg(c.short),
                    },
                );
            }
            VenueOutput::PositionModeChanged(c) => self.set_mode(c.account, c.hedge),
            // A position carried from the previous run (ADR 0026): the
            // ledger's own, with counters that start at zero.
            VenueOutput::Carried(c) if tracked(&c.account) => {
                self.positions.entry(c.account).or_default().insert(
                    c.instrument,
                    Position {
                        q: c.q,
                        basis: c.basis,
                        ..Position::default()
                    },
                );
            }
            VenueOutput::Funding(r) => {
                if let LedgerInput::CcpFlows { flows, .. } = &r.input {
                    for flow in flows {
                        let Some(instrument) = flow.instrument else {
                            continue;
                        };
                        if !tracked(&flow.account) {
                            continue;
                        }
                        let Some(c_q) =
                            self.specs.get(&instrument).map(ValidatedSpec::cash_quantum)
                        else {
                            continue;
                        };
                        let Ok(amount) = round_flow(&flow.amount, c_q) else {
                            continue;
                        };
                        let pos = self
                            .positions
                            .entry(flow.account)
                            .or_default()
                            .entry(instrument)
                            .or_default();
                        pos.funding = pos.funding.saturating_add(amount.0);
                        // The long leg takes its own rounded part, the
                        // short one the rest, as in the ledger.
                        if let Some(legs) = self.legs.get_mut(&(flow.account, instrument))
                            && let Some(exact) = &flow.long
                            && let Ok(long) = round_flow(exact, c_q)
                        {
                            let short = amount.0.saturating_sub(long.0);
                            legs.long.funding = legs.long.funding.saturating_add(long.0);
                            legs.short.funding = legs.short.funding.saturating_add(short);
                        }
                    }
                }
            }
            VenueOutput::Expiry(e) => {
                for s in &e.settlements {
                    for (account, held) in &mut self.positions {
                        let Some(mut p) = held.remove(&s.instrument) else {
                            continue;
                        };
                        // Legs together settle at the net position's value
                        // (ADR 0028), which a matched pair has none of.
                        if let Some(legs) = self.legs.remove(&(*account, s.instrument)) {
                            let value = s
                                .rows
                                .iter()
                                .find(|r| r.account == *account)
                                .map_or(0, |r| r.realised.saturating_add(r.basis));
                            let sum = self.settled.entry(*account).or_default();
                            sum.add(&legs.long);
                            sum.add(&legs.short);
                            sum.realised = sum
                                .realised
                                .saturating_add(value)
                                .saturating_sub(legs.long.basis)
                                .saturating_sub(legs.short.basis);
                            continue;
                        }
                        if let Some(row) = s.rows.iter().find(|r| r.account == *account) {
                            p.realised = p.realised.saturating_add(row.realised);
                        }
                        self.settled.entry(*account).or_default().add(&p);
                    }
                    self.forwards.remove(&s.instrument);
                }
            }
            _ => {}
        }
    }

    /// Sets `account`'s position mode (ADR 0028), which the core allows
    /// only with no derivative position open. The counters so far move to
    /// the account's settled ones: from here the legs, or the net position
    /// again, count from zero, so nothing is counted twice.
    fn set_mode(&mut self, account: AccountId, hedge: bool) {
        let changed = if hedge {
            self.hedged.insert(account)
        } else {
            self.hedged.remove(&account)
        };
        if !changed {
            return;
        }
        let sum = self.settled.entry(account).or_default();
        self.legs.retain(|(a, _), legs| {
            if *a == account {
                sum.add(&legs.long);
                sum.add(&legs.short);
            }
            *a != account
        });
        if let Some(held) = self.positions.get_mut(&account) {
            let specs = &self.specs;
            held.retain(|id, p| {
                let of_legs = p.q == 0 && specs.get(id).is_some_and(derivative);
                if of_legs && hedge {
                    sum.add(p);
                }
                !of_legs
            });
        }
    }

    /// `account`'s open positions' economics now (ADR 0024), by
    /// instrument; for a derivative of a hedged account, one row per open
    /// leg, the long one first (ADR 0028). No Greeks are priced here.
    fn economics(&self, account: AccountId) -> Vec<crate::positions::PositionEconomics> {
        let mut rows = Vec::new();
        for (id, pos) in self.positions.get(&account).into_iter().flatten() {
            let Some(spec) = self.specs.get(id) else {
                continue;
            };
            let mut push = |leg, pos: Position| {
                if pos.q != 0 {
                    rows.push(crate::positions::economics_of(
                        *id,
                        leg,
                        pos,
                        spec,
                        self.marks.get(id).copied(),
                        self.forwards.get(id).copied(),
                    ));
                }
            };
            match self.legs.get(&(account, *id)) {
                Some(legs) => {
                    push(Some(PositionSide::Long), legs.long);
                    push(Some(PositionSide::Short), legs.short);
                }
                None => push(None, *pos),
            }
        }
        rows
    }

    /// The counters of `account`'s closed positions now (QA N55), a
    /// hedged account's by leg.
    fn closed(&self, account: AccountId) -> ClosedTotals {
        let mut sum = self.settled.get(&account).copied().unwrap_or_default();
        for (id, net) in self.positions.get(&account).into_iter().flatten() {
            let held = match self.legs.get(&(account, *id)) {
                Some(legs) => [Some(&legs.long), Some(&legs.short)],
                None => [Some(net), None],
            };
            for p in held.into_iter().flatten().filter(|p| p.q == 0) {
                sum.add(p);
            }
        }
        sum
    }

    /// `account`'s per-position margins now; empty without the M2 rule or
    /// an index. A position the core could not price is left out.
    fn margins(&self, account: AccountId) -> Vec<(InstrumentId, i128, i128)> {
        let (Some((params, c_q)), Some(_)) = (self.margin, self.index) else {
            return Vec::new();
        };
        self.positions
            .get(&account)
            .into_iter()
            .flatten()
            .filter(|(_, p)| p.q != 0)
            .filter_map(|(id, p)| {
                let spec = self.specs.get(id)?.spec();
                let (im, mm) = position_margin_of(spec, *id, p.q, self, &params, c_q).ok()?;
                // A position with no margin (spot, a long option) is not
                // listed: the rows still sum to the view's `im` and `mm`.
                (im != 0 || mm != 0).then_some((*id, im, mm))
            })
            .collect()
    }
}

/// Whether `spec` is a derivative's: hedge mode has legs in those only.
fn derivative(spec: &ValidatedSpec) -> bool {
    spec.spec().kind != InstrumentKind::Spot
}

/// The positions of every account as the committed outputs leave them, for
/// who watches the whole venue (ADR 0033): the rows of an account are those
/// its own collateral view has, by the same rules.
#[derive(Debug, Default)]
pub struct PositionBook(Committed);

impl PositionBook {
    /// `accounts` start the run in hedge mode (ADR 0028).
    pub fn set_hedged(&mut self, accounts: impl IntoIterator<Item = AccountId>) {
        self.0.hedged.extend(accounts);
    }

    /// Whether `account` is in hedge mode now.
    #[must_use]
    pub fn is_hedged(&self, account: AccountId) -> bool {
        self.0.hedged.contains(&account)
    }

    /// Follows one output, in commit order.
    pub fn on_output(&mut self, out: &VenueOutput) {
        self.0.on_output(out, |_| true);
    }

    /// `account`'s open net positions, in lots, by instrument.
    pub fn nets(&self, account: AccountId) -> impl Iterator<Item = (InstrumentId, i64)> + '_ {
        let held = self.0.positions.get(&account).into_iter().flatten();
        held.filter(|(_, p)| p.q != 0).map(|(id, p)| (*id, p.q))
    }

    /// `account`'s open positions, by instrument; one row per open leg for
    /// a derivative of a hedged account, the long one first.
    #[must_use]
    pub fn economics(&self, account: AccountId) -> Vec<crate::positions::PositionEconomics> {
        self.0.economics(account)
    }
}

/// Every other point, keeping the first and the last: half the points
/// over the same span, the run's start kept (XM8-16).
fn thinned(points: &VecDeque<EquityPoint>) -> VecDeque<EquityPoint> {
    let mut out: VecDeque<EquityPoint> = points.iter().step_by(2).copied().collect();
    if let Some(last) = points.back()
        && out.back() != Some(last)
    {
        out.push_back(*last);
    }
    out
}

/// The held collateral views of the external accounts (13.8.4, I29).
#[derive(Debug, Default)]
pub struct HeldViews {
    /// Each account's feed.
    feed_of: BTreeMap<AccountId, u32>,
    held: BTreeMap<AccountId, VecDeque<HeldCollateral>>,
    capacity: usize,
    /// Views dropped by an overflow, per account (for `diag/`).
    dropped: BTreeMap<AccountId, u64>,
    outbound: BTreeMap<AccountId, Vec<Outbound<Arc<HeldCollateral>>>>,
    /// The last view released per account, for an account snapshot.
    last_sent: BTreeMap<AccountId, Arc<HeldCollateral>>,
    /// What each view's per-position margins are priced from (XM8-16).
    committed: Committed,
    /// Each account's equity since the run started, one point per
    /// simulated second, thinned past [`EQUITY_POINTS`] (XM8-16).
    equity: BTreeMap<AccountId, VecDeque<EquityPoint>>,
    sealed: bool,
}

impl HeldViews {
    /// Held views for `accounts` and their feeds, `capacity` per account.
    #[must_use]
    pub fn new(accounts: impl IntoIterator<Item = (AccountId, u32)>, capacity: usize) -> Self {
        Self {
            feed_of: accounts.into_iter().collect(),
            capacity: capacity.max(1),
            ..Self::default()
        }
    }

    /// Per-position margins under the M2 rule `params` with `c_q`
    /// (XM8-16); `None` (the scenario rule, or unset) lists none.
    pub fn set_margin(&mut self, margin: Option<(MarginParams, CashQuantum)>) {
        self.committed.margin = margin;
    }

    /// The margin rule set by [`Self::set_margin`].
    #[must_use]
    pub const fn margin(&self) -> Option<(MarginParams, CashQuantum)> {
        self.committed.margin
    }

    /// `accounts` start the run in hedge mode (ADR 0028).
    pub fn set_hedged(&mut self, accounts: impl IntoIterator<Item = AccountId>) {
        self.committed.hedged.extend(accounts);
    }

    /// The accounts in hedge mode now.
    #[must_use]
    pub const fn hedged(&self) -> &BTreeSet<AccountId> {
        &self.committed.hedged
    }

    /// An instrument listed before the run (a venue built with its specs,
    /// so no `Listed` output names it), for pricing margins (XM8-16).
    pub fn define(&mut self, spec: ValidatedSpec) {
        Arc::make_mut(&mut self.committed.specs).insert(spec.spec().id, spec);
    }

    /// Every spec known, shared: what a REST position answer prices an
    /// option's Greeks from (ADR 0024).
    #[must_use]
    pub fn specs(&self) -> Arc<BTreeMap<InstrumentId, ValidatedSpec>> {
        Arc::clone(&self.committed.specs)
    }

    /// An account view connection of `account`. A connection for an
    /// account with no declared feed is refused: its queue is closed.
    /// After the seal the queue is closed at once
    /// (L6). Closed and dropped queues are pruned first.
    pub fn subscribe(&mut self, account: AccountId, queue: Outbound<Arc<HeldCollateral>>) {
        if self.sealed || !self.feed_of.contains_key(&account) {
            queue.close();
            return;
        }
        let conns = self.outbound.entry(account).or_default();
        conns.retain(|q| q.state() == OutboundState::Open);
        if conns.len() >= MAX_ACCOUNT_VIEWS {
            queue.close();
            return;
        }
        conns.push(queue);
    }

    /// Drops `account`'s closed and dropped connections now.
    pub fn prune(&mut self, account: AccountId) {
        if let Some(conns) = self.outbound.get_mut(&account) {
            conns.retain(|q| q.state() == OutboundState::Open);
        }
    }

    /// The equity curve of `account` released so far, oldest first
    /// (XM8-16): what a client that connects late has not seen.
    #[must_use]
    pub fn equity_history(&self, account: AccountId) -> Vec<EquityPoint> {
        self.equity
            .get(&account)
            .map(|q| q.iter().copied().collect())
            .unwrap_or_default()
    }

    /// The last view released to `account` (I29), for its snapshot.
    #[must_use]
    pub fn last_sent(&self, account: AccountId) -> Option<Arc<HeldCollateral>> {
        self.last_sent.get(&account).cloned()
    }

    /// An account opened during the run (ADR 0019) that reads `feed`: from
    /// now on its collateral views are held and released as a declared
    /// account's. Returns `false` (nothing changes) when the account is
    /// already known or after the seal.
    pub fn add_account(&mut self, account: AccountId, feed: u32) -> bool {
        if self.sealed || self.feed_of.contains_key(&account) {
            return false;
        }
        self.feed_of.insert(account, feed);
        true
    }

    /// Whether `account` reads a declared feed, so has collateral views.
    #[must_use]
    pub fn has_feed(&self, account: AccountId) -> bool {
        self.feed_of.contains_key(&account)
    }

    /// Whether `account` can take one more view connection now: a declared
    /// feed, not sealed, below [`MAX_ACCOUNT_VIEWS`] open connections.
    #[must_use]
    pub fn can_subscribe(&self, account: AccountId) -> bool {
        !self.sealed
            && self.feed_of.contains_key(&account)
            && self.outbound.get(&account).map_or(0, |c| {
                c.iter()
                    .filter(|q| q.state() == OutboundState::Open)
                    .count()
            }) < MAX_ACCOUNT_VIEWS
    }

    /// Views of `account` dropped by an overflow.
    #[must_use]
    pub fn dropped(&self, account: AccountId) -> u64 {
        self.dropped.get(&account).copied().unwrap_or(0)
    }

    /// Views of `account` held now.
    #[must_use]
    pub fn held(&self, account: AccountId) -> usize {
        self.held.get(&account).map_or(0, VecDeque::len)
    }

    /// Holds the collateral views of input `seq`.
    pub fn on_committed<'a>(
        &mut self,
        seq: u64,
        t: SimTime,
        outputs: impl IntoIterator<Item = &'a VenueOutput>,
    ) {
        for out in outputs {
            // In commit order: the view's margins see what the core saw.
            self.committed
                .on_output(out, |a| self.feed_of.contains_key(a));
            if let VenueOutput::Collateral(view) = out
                && self.feed_of.contains_key(&view.account)
            {
                let margins = self.committed.margins(view.account);
                let positions = self.committed.economics(view.account);
                let closed = self.committed.closed(view.account);
                let q = self.held.entry(view.account).or_default();
                q.push_back(HeldCollateral {
                    seq,
                    t,
                    view: *view,
                    margins,
                    positions,
                    specs: Arc::clone(&self.committed.specs),
                    closed,
                });
                if q.len() > self.capacity {
                    q.pop_front();
                    *self.dropped.entry(view.account).or_default() += 1;
                }
            }
        }
    }

    /// Releases every held view whose feed has no unreleased input at or
    /// below its seq. `oldest_pending(feed)` is `Some` of the feed's first
    /// unreleased input (`Some(None)`: nothing pending), or `None` when the
    /// feed has no view: such an account's views are never released, only
    /// held and dropped (fail closed). Returns what it
    /// sent, per account, in seq order.
    pub fn release(
        &mut self,
        oldest_pending: impl Fn(u32) -> Option<Option<u64>>,
    ) -> Vec<Arc<HeldCollateral>> {
        let mut sent = Vec::new();
        for (account, q) in &mut self.held {
            let Some(feed) = self.feed_of.get(account) else {
                continue;
            };
            let Some(blocked) = oldest_pending(*feed) else {
                continue;
            };
            while q.front().is_some_and(|h| blocked.is_none_or(|b| h.seq < b)) {
                let Some(h) = q.pop_front() else {
                    break;
                };
                let h = Arc::new(h);
                if let Some(conns) = self.outbound.get_mut(account) {
                    conns.retain(|c| {
                        let _ = c.try_push(Arc::clone(&h));
                        c.state() == OutboundState::Open
                    });
                }
                // One point per simulated second: a later view of the same
                // second replaces it.
                let curve = self.equity.entry(*account).or_default();
                let point = EquityPoint {
                    t: h.t,
                    equity: h.view.equity,
                };
                let second = |t: SimTime| t.0 / 1_000_000_000;
                if curve.back().is_some_and(|p| second(p.t) == second(h.t)) {
                    curve.pop_back();
                }
                curve.push_back(point);
                if curve.len() > EQUITY_POINTS {
                    *curve = thinned(curve);
                }
                self.last_sent.insert(*account, Arc::clone(&h));
                sent.push(h);
            }
        }
        sent
    }

    /// At the seal: held views are dropped, never flushed, and every
    /// account view connection is closed, so it learns the run ended.
    pub fn seal(&mut self) {
        self.held.clear();
        for conns in self.outbound.values() {
            for q in conns {
                q.close();
            }
        }
        self.outbound.clear();
        self.sealed = true;
    }

    /// The account of each declared feed account, for validation.
    pub(crate) fn feeds_of(&self) -> impl Iterator<Item = (&AccountId, &u32)> {
        self.feed_of.iter()
    }
}

#[cfg(test)]
mod oi_tests {
    use super::*;
    use xynthex_core::ledger::SettlementRecord;
    use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
    use xynthex_core::lifecycle::ExpiryRecord;
    use xynthex_core::outputs::{AdlFill, Fill, Liquidity};
    use xynthex_core::reference::MarkBranch;
    use xynthex_driver::external::FeedSet;
    use xynthex_driver::feed::{Conflation, LatencyModel};
    use xynthex_types::{
        AssetCode, CashQuantum, ExecId, FeeScheduleId, InstrumentKind, InstrumentSpec, OrderId,
        Seq, SimDuration, TradeId,
    };

    const SPOT: InstrumentId = InstrumentId(0);
    const PERP: InstrumentId = InstrumentId(1);

    fn listed(id: InstrumentId, kind: InstrumentKind) -> VenueOutput {
        let mut spec = InstrumentSpec {
            id,
            symbol: String::new(),
            kind,
            underlying: AssetCode::new("XYZ").unwrap(),
            quote: AssetCode::new("USDC").unwrap(),
            settlement: AssetCode::new("USDC").unwrap(),
            contract_size: Decimal::ONE,
            tick: Decimal::new(1, 2),
            lot: Decimal::ONE,
            min_qty: Lots(1),
            max_qty: Lots(1_000),
            fee_schedule: FeeScheduleId(0),
            dated: None,
        };
        spec.symbol = spec.canonical_symbol().unwrap();
        let fees = FeeSchedule {
            maker_bps: Decimal::ZERO,
            taker_bps: Decimal::ZERO,
            basis: FeeBasis::Notional,
        };
        VenueOutput::Listed(spec.validate(CashQuantum::MICRO).unwrap(), Ticks(1), fees)
    }

    fn fill(id: InstrumentId, seq: u64, account: u32, side: Side, qty: u64) -> VenueOutput {
        VenueOutput::Core(CoreOutput::Fill(Fill {
            exec: ExecId {
                seq: Seq(seq),
                index: account,
            },
            trade: TradeId(seq),
            order: OrderId(u64::from(account)),
            account: AccountId(account),
            instrument: id,
            side,
            liquidity: Liquidity::Maker,
            price: Ticks(100),
            qty: Lots(qty),
            leaves: Lots(0),
            fee: 0,
            leg: None,
        }))
    }

    fn adl(seq: u64, account: u32, position: i64) -> VenueOutput {
        VenueOutput::Core(CoreOutput::AdlClose(AdlFill {
            exec: ExecId {
                seq: Seq(seq),
                index: account,
            },
            account: AccountId(account),
            instrument: PERP,
            lots: Lots(1),
            position,
            cash: 0,
            at_mark: true,
        }))
    }

    fn expiry(t: SimTime) -> VenueOutput {
        VenueOutput::Expiry(ExpiryRecord {
            expiry: t,
            price: Decimal::ONE,
            samples: 1,
            fixings: vec![],
            carried: None,
            stale_count: 0,
            legs: Vec::new(),
            settlements: vec![SettlementRecord {
                seq: Seq(9),
                t,
                instrument: PERP,
                expiry: t,
                price: Decimal::ONE,
                rows: vec![],
            }],
        })
    }

    fn mark(t: SimTime, value: i64) -> VenueOutput {
        VenueOutput::Mark(MarkEvent {
            instrument: PERP,
            t,
            value: Decimal::from(value),
            branch: MarkBranch::Model,
            forward: None,
        })
    }

    fn oi(v: &FeedView, id: InstrumentId) -> Option<u64> {
        v.state().instruments.get(&id).and_then(|i| i.open_interest)
    }

    /// The `(instSeq, eventT, openInterest)` of each `Mark` of a release.
    fn marks(out: &[Arc<MdMessage>]) -> Vec<(u64, SimTime, Option<u64>)> {
        out.iter()
            .filter_map(|m| match m.as_ref() {
                MdMessage::Mark {
                    inst_seq,
                    event_t,
                    open_interest,
                    ..
                } => Some((*inst_seq, *event_t, *open_interest)),
                _ => None,
            })
            .collect()
    }

    fn view() -> FeedView {
        let spec = ExternalFeedSpec {
            id: 1,
            set: FeedSet::Listed,
            latency: LatencyModel::Fixed(SimDuration::from_millis(1).unwrap()),
            conflation: Conflation::EveryDelta,
        };
        FeedView::new(&spec, 8)
    }

    /// XM8-14: open interest moves only with the feed's release (I19): a
    /// committed fill, ADL close or expiry changes it at the release that
    /// reaches its `seq`, never before, and it is the sum of the long
    /// positions.
    #[test]
    fn open_interest_never_runs_ahead_of_the_release() {
        let mut v = view();
        let t = SimTime(0);
        v.on_committed(1, t, &[listed(PERP, InstrumentKind::Perpetual)]);
        v.release(1, t);
        assert_eq!(oi(&v, PERP), Some(0), "a listed perpetual starts at 0");
        // 1 buys 3 from 2; then 2 buys 1 back from 1; then 3 buys 2 from 2.
        v.on_committed(
            2,
            t,
            &[
                fill(PERP, 2, 1, Side::Buy, 3),
                fill(PERP, 2, 2, Side::Sell, 3),
            ],
        );
        v.on_committed(
            3,
            t,
            &[
                fill(PERP, 3, 2, Side::Buy, 1),
                fill(PERP, 3, 1, Side::Sell, 1),
            ],
        );
        v.on_committed(
            4,
            t,
            &[
                fill(PERP, 4, 3, Side::Buy, 2),
                fill(PERP, 4, 2, Side::Sell, 2),
            ],
        );
        // ADL closes account 3 to 1 lot, account 2 to -3.
        v.on_committed(5, t, &[adl(5, 3, 1), adl(5, 2, -3)]);
        v.on_committed(6, t, &[expiry(t)]);
        assert_eq!(oi(&v, PERP), Some(0), "nothing released yet");
        v.release(2, t);
        assert_eq!(oi(&v, PERP), Some(3));
        v.release(3, t);
        assert_eq!(oi(&v, PERP), Some(2));
        // A release short of the next commit changes nothing.
        v.release(3, t);
        assert_eq!(oi(&v, PERP), Some(2));
        v.release(4, t);
        assert_eq!(oi(&v, PERP), Some(4), "longs: 1 holds 2, 3 holds 2");
        v.release(5, t);
        assert_eq!(oi(&v, PERP), Some(3), "after ADL: 1 holds 2, 3 holds 1");
        v.release(6, t);
        assert_eq!(oi(&v, PERP), Some(0), "expiry clears every position");
    }

    /// XM8-14 (review finding 3): a mark is republished only when the
    /// instrument's open interest changes, not on any position change; a
    /// spot instrument has none and is not tracked.
    #[test]
    fn an_unchanged_open_interest_republishes_nothing() {
        let mut v = view();
        let t0 = SimTime(0);
        let t1 = SimTime(10);
        v.on_committed(
            1,
            t0,
            &[
                listed(SPOT, InstrumentKind::Spot),
                listed(PERP, InstrumentKind::Perpetual),
                mark(t0, 100),
            ],
        );
        v.release(1, t0);
        assert_eq!(oi(&v, SPOT), None, "spot has no open interest");
        v.on_committed(
            2,
            t1,
            &[
                fill(PERP, 2, 1, Side::Buy, 2),
                fill(PERP, 2, 2, Side::Sell, 2),
            ],
        );
        let out = v.release(2, t1);
        // The mark again, at its own instant, with the new open interest.
        assert_eq!(marks(&out), vec![(2, t0, Some(2))]);
        // 1 sells its 2 lots to 3: open interest stays 2.
        v.on_committed(
            3,
            t1,
            &[
                fill(PERP, 3, 3, Side::Buy, 2),
                fill(PERP, 3, 1, Side::Sell, 2),
            ],
        );
        let out = v.release(3, t1);
        assert_eq!(oi(&v, PERP), Some(2));
        assert_eq!(marks(&out), vec![], "open interest unchanged at 2");
        // Spot fills move no open interest and publish no mark.
        v.on_committed(
            4,
            t1,
            &[
                fill(SPOT, 4, 1, Side::Buy, 5),
                fill(SPOT, 4, 2, Side::Sell, 5),
            ],
        );
        let out = v.release(4, t1);
        assert_eq!(marks(&out), vec![]);
        assert_eq!(oi(&v, SPOT), None);
    }

    fn cview(account: u32, equity: i128) -> VenueOutput {
        VenueOutput::Collateral(CollateralView {
            account: AccountId(account),
            cash_usdc: 0,
            xyz: 0,
            equity,
            collateral: equity,
            im: 0,
            mm: 0,
            state: xynthex_core::ledger::collateral::AccountState::Healthy,
            debt: 0,
        })
    }

    fn pmark(id: InstrumentId, value: u64) -> VenueOutput {
        VenueOutput::Mark(MarkEvent {
            instrument: id,
            t: SimTime(0),
            value: Decimal::from(value),
            branch: MarkBranch::Model,
            forward: None,
        })
    }

    fn pindex(value: u64) -> VenueOutput {
        VenueOutput::Index(IndexEvent {
            t: SimTime(0),
            value: Decimal::from(value),
            stale: false,
            stale_count: 0,
        })
    }

    /// XM8-16 (review P2): a view's margins are priced from the positions
    /// and marks committed when the core computed it. A fill and a mark of
    /// a later input, read before the view is released, do not reach it.
    #[test]
    fn a_views_margins_are_those_of_its_own_input() {
        let mut held = HeldViews::new([(AccountId(7), 1)], 8);
        held.set_margin(Some((MarginParams::default(), CashQuantum::MICRO)));
        // A spot holding carries no margin: it is not listed (review N1).
        let one = [
            listed(SPOT, InstrumentKind::Spot),
            listed(PERP, InstrumentKind::Perpetual),
            pindex(100),
            pmark(PERP, 100),
            fill(SPOT, 1, 7, Side::Buy, 5),
            fill(PERP, 1, 7, Side::Buy, 2),
            cview(7, 1),
        ];
        held.on_committed(1, SimTime(1), &one);
        let two = [
            fill(PERP, 2, 7, Side::Buy, 4),
            pmark(PERP, 200),
            cview(7, 2),
        ];
        held.on_committed(2, SimTime(2), &two);
        let sent = held.release(|_| Some(None));
        // 2 lots at 100: IM 2 * 0.10 * 100 = 20 USDC, MM 10.
        assert_eq!(sent[0].margins, [(PERP, 20_000_000, 10_000_000)]);
        // 6 lots at 200: IM 120, MM 60.
        assert_eq!(sent[1].margins, [(PERP, 120_000_000, 60_000_000)]);
        // Without the M2 rule (the scenario rule) no margins are listed.
        let mut pm = HeldViews::new([(AccountId(7), 1)], 8);
        pm.on_committed(1, SimTime(1), &one);
        assert!(pm.release(|_| Some(None))[0].margins.is_empty());
    }

    /// ADR 0024: the hub follows a position with the ledger's own
    /// functions, so its counters are the core ledger's after fills (an
    /// open, a reduction, a flip), a funding flow and an ADL close, and its
    /// unrealised PnL is the ledger's at the same mark.
    #[test]
    fn the_views_positions_are_the_ledgers() {
        use xynthex_core::funding::FundingRecord;
        use xynthex_core::ledger::{
            AdlClose, AdlLine, Cause, CcpFlow, Fill as LedgerFill, Ledger, LedgerInput, Refs,
            Side as LSide,
        };
        use xynthex_types::{Exact, Factor};
        let VenueOutput::Listed(spec, _, _) = listed(PERP, InstrumentKind::Perpetual) else {
            unreachable!()
        };
        let fees = FeeSchedule {
            maker_bps: Decimal::new(-1, 0),
            taker_bps: Decimal::new(5, 0),
            basis: FeeBasis::Notional,
        };
        let (a, b) = (AccountId(7), AccountId(8));
        let mut ledger =
            Ledger::new(CashQuantum::MICRO, &[a, b], vec![(spec.clone(), fees)]).unwrap();
        let mut held = HeldViews::new([(a, 1)], 8);
        held.on_committed(0, SimTime(0), &[VenueOutput::Listed(spec, Ticks(1), fees)]);
        // `a` takes `qty` lots at `price` ticks (0.01 USDC) from `b`.
        let mut trade = |seq: u64, side: LSide, price: u128, qty: u64| {
            let fill = LedgerFill {
                seq: Seq(seq),
                t: SimTime(seq),
                trade: TradeId(seq),
                maker_exec: ExecId {
                    seq: Seq(seq),
                    index: 0,
                },
                taker_exec: ExecId {
                    seq: Seq(seq),
                    index: 1,
                },
                instrument: PERP,
                maker: b,
                taker: a,
                aggressor: side,
                price: Ticks(price),
                quantity: Lots(qty),
                index: Decimal::ONE_HUNDRED,
                mark: None,
                maker_leg: None,
                taker_leg: None,
            };
            let rec = ledger
                .apply(&LedgerInput::Fill(fill))
                .unwrap()
                .fill
                .unwrap();
            let leg = |account: AccountId, side: Side, fee: i128| {
                VenueOutput::Core(CoreOutput::Fill(Fill {
                    exec: ExecId {
                        seq: Seq(seq),
                        index: 0,
                    },
                    trade: TradeId(seq),
                    order: OrderId(seq),
                    account,
                    instrument: PERP,
                    side,
                    liquidity: Liquidity::Maker,
                    price: Ticks(price),
                    qty: Lots(qty),
                    leaves: Lots(0),
                    fee,
                    leg: None,
                }))
            };
            let (mine, theirs) = match side {
                LSide::Buy => (Side::Buy, Side::Sell),
                LSide::Sell => (Side::Sell, Side::Buy),
            };
            [leg(b, theirs, rec.maker_fee), leg(a, mine, rec.taker_fee)]
        };
        let mut outs = Vec::new();
        outs.extend(trade(1, LSide::Buy, 10_000, 10));
        outs.extend(trade(2, LSide::Sell, 11_000, 4));
        outs.extend(trade(3, LSide::Sell, 9_000, 10));
        // Funding: `a` receives 1.2345675 USDC, rounded half to even.
        let flows = LedgerInput::CcpFlows {
            seq: Seq(4),
            t: SimTime(4),
            cause: Cause::Funding,
            refs: Refs::FundingInstant(SimTime(4)),
            flows: vec![CcpFlow {
                account: a,
                instrument: Some(PERP),
                amount: Exact::product(&[Factor::Dec(Decimal::new(12_345_675, 7))], "t").unwrap(),
                long: None,
            }],
        };
        ledger.apply(&flows).unwrap();
        outs.push(VenueOutput::Funding(FundingRecord {
            instrument: PERP,
            t: SimTime(4),
            premium: Decimal::ZERO,
            valid_samples: 0,
            interest: Decimal::ZERO,
            rate: Decimal::ZERO,
            mark: Decimal::ONE_HUNDRED,
            input: flows,
        }));
        // ADL: `a`'s short of 4 closes 2 at 95 USDC, `b`'s long 2.
        let line = |account, index, cash| AdlLine {
            account,
            exec: ExecId { seq: Seq(5), index },
            lots: 2,
            cash,
        };
        ledger
            .apply(&LedgerInput::Adl {
                seq: Seq(5),
                t: SimTime(5),
                closes: vec![AdlClose {
                    instrument: PERP,
                    lines: vec![line(a, 0, -190_000_000), line(b, 1, 190_000_000)],
                }],
                top_up: (a, 0),
            })
            .unwrap();
        outs.push(VenueOutput::Core(CoreOutput::AdlClose(AdlFill {
            exec: ExecId {
                seq: Seq(5),
                index: 0,
            },
            account: a,
            instrument: PERP,
            lots: Lots(2),
            position: -2,
            cash: -190_000_000,
            at_mark: true,
        })));
        outs.push(pmark(PERP, 95));
        outs.push(cview(7, 1));
        held.on_committed(5, SimTime(5), &outs);
        let sent = held.release(|_| Some(None));
        let p = &sent.last().unwrap().positions;
        assert_eq!(p.len(), 1);
        let want = ledger.position(a, PERP);
        assert_eq!(p[0].position, want);
        assert_eq!(want.q, -2);
        assert!(want.realised != 0 && want.fees != 0 && want.funding == 1_234_568);
        assert_eq!(
            p[0].upnl,
            Some(ledger.upnl(a, PERP, Decimal::from(95)).unwrap().0)
        );
        // The short of 2 is at 90 USDC: its basis is -180 USDC.
        assert_eq!(p[0].entry_price, Some(Decimal::from(90)));
        assert!(p[0].forward.is_none(), "a perpetual has no Greeks");
    }

    /// QA N55: a position carried from the previous run and closed in this
    /// one leaves the rows, but what it realised against its carried basis
    /// stays in the view, as does what an expiry settled.
    #[test]
    fn a_view_keeps_what_its_closed_positions_realised() {
        let a = AccountId(7);
        let mut held = HeldViews::new([(a, 1)], 8);
        let carried = VenueOutput::Carried(xynthex_core::ledger::CarriedPosition {
            account: a,
            instrument: PERP,
            q: 2,
            basis: 1_500_000,
        });
        held.on_committed(
            1,
            SimTime(1),
            &[
                listed(PERP, InstrumentKind::Perpetual),
                carried,
                cview(7, 1),
            ],
        );
        // Sold at 1 USDC: one lot, then the other.
        held.on_committed(
            2,
            SimTime(2),
            &[fill(PERP, 2, 7, Side::Sell, 1), cview(7, 1)],
        );
        held.on_committed(
            3,
            SimTime(3),
            &[fill(PERP, 3, 7, Side::Sell, 1), cview(7, 1)],
        );
        let sent = held.release(|_| Some(None));
        assert_eq!(sent[0].closed, ClosedTotals::default());
        assert_eq!(sent[1].closed, ClosedTotals::default());
        assert_eq!(sent[1].positions[0].position.realised, 250_000);
        assert!(sent[2].positions.is_empty());
        assert_eq!(sent[2].closed.realised, 500_000);
        // Opened again and settled at its expiry.
        let expiry = VenueOutput::Expiry(ExpiryRecord {
            expiry: SimTime(5),
            price: Decimal::ONE,
            samples: 1,
            fixings: vec![Decimal::ONE],
            carried: None,
            stale_count: 0,
            legs: Vec::new(),
            settlements: vec![SettlementRecord {
                seq: Seq(5),
                t: SimTime(5),
                instrument: PERP,
                expiry: SimTime(5),
                price: Decimal::ONE,
                rows: vec![xynthex_core::ledger::SettlementRow {
                    account: a,
                    q: 3,
                    basis: 3_000_000,
                    transfer: 40_000,
                    realised: 40_000,
                }],
            }],
        });
        held.on_committed(
            4,
            SimTime(4),
            &[fill(PERP, 4, 7, Side::Buy, 3), cview(7, 1)],
        );
        held.on_committed(5, SimTime(5), &[expiry, cview(7, 1)]);
        let sent = held.release(|_| Some(None));
        assert_eq!(sent[0].closed.realised, 0, "it is in the open row again");
        assert_eq!(sent[0].positions[0].position.realised, 500_000);
        assert_eq!(sent[1].closed.realised, 540_000);
    }

    /// XM8-16 (review m1): past the cap the equity curve is thinned, not
    /// cut: its first point, the run's start, stays.
    #[test]
    fn the_equity_curve_keeps_the_runs_start() {
        let mut held = HeldViews::new([(AccountId(7), 1)], 8);
        let n = EQUITY_POINTS as u64 + 1_000;
        for s in 1..=n {
            held.on_committed(s, SimTime(s * 1_000_000_000), [&cview(7, i128::from(s))]);
            let _ = held.release(|_| Some(None));
        }
        let curve = held.equity_history(AccountId(7));
        assert!(curve.len() <= EQUITY_POINTS);
        assert_eq!(curve.first().map(|p| p.t), Some(SimTime(1_000_000_000)));
        assert_eq!(curve.last().map(|p| p.t), Some(SimTime(n * 1_000_000_000)));
        assert!(curve.windows(2).all(|w| w[0].t < w[1].t));
    }
}
