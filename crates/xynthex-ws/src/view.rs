//! The edge's copy of a released feed view, and its rendering on the wire
//! (`docs/design/gateway.md` 13.2, 13.4).
//!
//! A connection starts from the hub's snapshot ([`ViewState`], the view at
//! the last release, I19) and applies every message it receives after it.
//! At each `ReleaseEnd` its [`Mirror`] equals the hub's view at that
//! release, so a snapshot it serves later (a new subscription, a resync, a
//! REST query) is the released view at a release boundary, never the
//! at-commit replica.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use xynthex_core::orders::Side;
use xynthex_core::router::InstrumentStatus;
use xynthex_gateway::feeds::{InstrumentView, MdMessage, ViewState};
use xynthex_gateway::queues::Queue;
use xynthex_types::{InstrumentId, InstrumentKind, OptionRight, SimTime, ValidatedSpec};

use crate::wire::{
    Digits, Digits128, FixingPoint, ForwardPoint, IndexPoint, Level, LevelOrder, Published, Server,
};

/// The released view a connection holds.
#[derive(Debug, Clone)]
pub struct Mirror {
    state: ViewState,
    trades_kept: usize,
    /// The release in progress: a message after a `ReleaseEnd` opens one.
    in_release: bool,
    /// Each instrument's last definition or status change seen (13.4: a
    /// definition re-sent in a list carries it).
    def_of: BTreeMap<InstrumentId, u64>,
}

/// REST's view of a feed (13.8.3): a [`Mirror`] that changes only a whole
/// release at a time, so a query between two messages of a release still
/// answers the last boundary (I19).
#[derive(Debug, Clone)]
pub struct RestView {
    mirror: Mirror,
    pending: Vec<Arc<MdMessage>>,
    /// The released trades' one second bars (XM8-24), applied with the
    /// release like the mirror.
    candles: xynthex_gateway::candles::CandleStore,
    /// The history feed's view writes the history store (XM9-M1b).
    history: Option<HistoryOut>,
    /// The latest event time this feed released (XM9-M1b): a store row
    /// of a later time is not this feed's yet, whichever feed wrote it.
    applied_t: u64,
}

/// Where a history feed's view sends its releases.
#[derive(Debug, Clone)]
pub struct HistoryOut {
    /// To the writer.
    pub sender: xynthex_history::HistorySender,
    /// The run's id.
    pub run_id: String,
    /// The run's start instant, simulated ns.
    pub run_start: u64,
    /// Wait for room instead of dropping (a rebuild).
    pub wait: bool,
}

impl RestView {
    /// From the hub's snapshot.
    #[must_use]
    pub fn new(state: ViewState, trades_kept: usize) -> Self {
        Self::with_candles(
            state,
            trades_kept,
            xynthex_gateway::candles::CandleStore::default(),
        )
    }

    /// From the hub's snapshot, with the candle history so far: the
    /// snapshot carries no trades, so a resubscribed view keeps its
    /// predecessor's.
    #[must_use]
    pub const fn with_candles(
        state: ViewState,
        trades_kept: usize,
        candles: xynthex_gateway::candles::CandleStore,
    ) -> Self {
        Self {
            mirror: Mirror::new(state, trades_kept),
            pending: Vec::new(),
            candles,
            history: None,
            applied_t: 0,
        }
    }

    /// The latest event time of the messages this view applied: this
    /// feed has released every event at or before it (each feed releases
    /// in event order). 0 before the first.
    #[must_use]
    pub const fn applied_t(&self) -> u64 {
        self.applied_t
    }

    /// Carries a predecessor's [`Self::applied_t`] (a resubscribe).
    #[must_use]
    pub const fn with_applied_t(mut self, t: u64) -> Self {
        self.applied_t = t;
        self
    }

    /// This view writes the history store.
    #[must_use]
    pub fn with_history(mut self, out: HistoryOut) -> Self {
        self.history = Some(out);
        self
    }

    /// After a resubscribe of the history feed's view (XM9-M1b): the
    /// releases between `from` (the last one the previous view applied)
    /// and this view's snapshot never reached the writer. A `resubscribe`
    /// gap marks them, and every instrument of the snapshot is listed
    /// again with its status (an upsert), so a listing released meanwhile
    /// is not missing from the store.
    pub fn resync(&self, from: u64) {
        let Some(out) = &self.history else {
            return;
        };
        let state = self.mirror.state();
        let to = state.release_t.map_or(from, |x| x.0);
        let mut events = vec![xynthex_history::Event::Lost { from, to }];
        for v in state.instruments.values() {
            events.push(xynthex_history::Event::Listed(Box::new(listing(
                &v.spec, to,
            ))));
            events.push(xynthex_history::Event::Status {
                symbol: v.spec.spec().symbol.clone(),
                status: status_name(v.status).to_owned(),
                t: to,
            });
        }
        out.sender.send(xynthex_history::Release {
            run_id: out.run_id.clone(),
            run_start: out.run_start,
            release_t: to,
            events,
        });
    }

    /// The candle history at the last release boundary (XM8-24).
    #[must_use]
    pub const fn candles(&self) -> &xynthex_gateway::candles::CandleStore {
        &self.candles
    }

    /// The candle history, taken out (a resubscribe carries it over).
    #[must_use]
    pub fn into_candles(self) -> xynthex_gateway::candles::CandleStore {
        self.candles
    }

    /// The view at the last release boundary.
    #[must_use]
    pub const fn mirror(&self) -> &Mirror {
        &self.mirror
    }

    /// Takes one released message: held until its release ends, then the
    /// whole release is applied. True when a release was applied.
    pub fn push(&mut self, m: Arc<MdMessage>) -> bool {
        if matches!(*m, MdMessage::Sealed { .. })
            && let Some(out) = &self.history
        {
            out.sender.mark_sealed();
        }
        let end = matches!(*m, MdMessage::ReleaseEnd { .. });
        self.pending.push(m);
        if !end {
            return false;
        }
        let release = std::mem::take(&mut self.pending);
        for m in &release {
            if let MdMessage::Trade {
                inst_seq,
                event_t,
                trade,
            } = &**m
            {
                self.candles.add(*inst_seq, *event_t, trade);
            }
            if let Some(t) = event_t_of(m) {
                self.applied_t = self.applied_t.max(t);
            }
            self.mirror.apply(m);
        }
        if let Some(out) = &self.history {
            let r = history_release(&self.mirror, out, &release);
            if out.wait {
                out.sender.send_wait(r);
            } else {
                out.sender.send(r);
            }
        }
        true
    }
}

/// A message's event time, for the messages that carry one.
const fn event_t_of(m: &MdMessage) -> Option<u64> {
    match m {
        MdMessage::Definition { event_t, .. }
        | MdMessage::Status { event_t, .. }
        | MdMessage::Trade { event_t, .. }
        | MdMessage::Mark { event_t, .. }
        | MdMessage::Funding { event_t, .. }
        | MdMessage::Index { event_t, .. }
        | MdMessage::Forward { event_t, .. }
        | MdMessage::Fixing { event_t, .. }
        | MdMessage::Settlement { event_t, .. } => Some(event_t.0),
        _ => None,
    }
}

/// A release's history events (XM9-M1b), after the mirror applied it:
/// instruments are named by their symbol.
fn history_release(
    mirror: &Mirror,
    out: &HistoryOut,
    release: &[Arc<MdMessage>],
) -> xynthex_history::Release {
    use xynthex_history::Event;
    let symbol = |id: &xynthex_types::InstrumentId| {
        mirror
            .state()
            .instruments
            .get(id)
            .map(|v| v.spec.spec().symbol.clone())
    };
    let mut events = Vec::new();
    let mut release_t = 0;
    for m in release {
        match &**m {
            MdMessage::Definition { event_t, spec, .. } => {
                events.push(Event::Listed(Box::new(listing(spec, event_t.0))));
            }
            MdMessage::Status {
                event_t,
                instrument,
                status,
                ..
            } => {
                if let Some(symbol) = symbol(instrument) {
                    events.push(Event::Status {
                        symbol,
                        status: status_name(*status).to_owned(),
                        t: event_t.0,
                    });
                }
            }
            MdMessage::Trade { event_t, trade, .. } => {
                if let Some(symbol) = symbol(&trade.instrument) {
                    events.push(Event::Trade {
                        symbol,
                        t: event_t.0,
                        price: trade.price.0,
                        qty: trade.qty.0,
                    });
                }
            }
            MdMessage::Index { event_t, index, .. } => events.push(Event::Index {
                t: event_t.0,
                value: index.value,
            }),
            MdMessage::Funding {
                event_t, funding, ..
            } => {
                if let Some(symbol) = symbol(&funding.instrument) {
                    events.push(Event::Funding {
                        symbol,
                        t: event_t.0,
                        rate: funding.rate,
                        premium: funding.premium,
                        interest: funding.interest,
                        mark: funding.mark,
                    });
                }
            }
            MdMessage::Settlement {
                event_t,
                expiry,
                price,
                ..
            } => events.push(Event::Settlement {
                expiry: expiry.0,
                t: event_t.0,
                price: *price,
            }),
            MdMessage::ReleaseEnd { release_t: r, .. } => release_t = r.0,
            _ => {}
        }
    }
    xynthex_history::Release {
        run_id: out.run_id.clone(),
        run_start: out.run_start,
        release_t,
        events,
    }
}

/// An instrument's listing as the history store keeps it.
fn listing(v: &ValidatedSpec, t: u64) -> xynthex_history::Listing {
    let s = v.spec();
    let (kind, strike, put_call) = match s.kind {
        InstrumentKind::Spot => ("Spot", None, "None"),
        InstrumentKind::Future => ("Future", None, "None"),
        InstrumentKind::Perpetual => ("Perpetual", None, "None"),
        InstrumentKind::Option { strike, right } => (
            "Option",
            Some(xynthex_types::Decimal::from(strike)),
            match right {
                OptionRight::Call => "Call",
                OptionRight::Put => "Put",
            },
        ),
    };
    xynthex_history::Listing {
        symbol: s.symbol.clone(),
        kind: kind.to_owned(),
        underlying: s.underlying.to_string(),
        quote: s.quote.to_string(),
        expiry: s.dated.map_or(0, |d| d.expiry.0),
        strike,
        put_call: put_call.to_owned(),
        tick: Published::from(s.tick).as_str().to_owned(),
        lot: Published::from(s.lot).as_str().to_owned(),
        contract_size: Published::from(s.contract_size).as_str().to_owned(),
        settlement: s.settlement.to_string(),
        min_qty: s.min_qty.0,
        max_qty: s.max_qty.0,
        fee_schedule: s.fee_schedule.0,
        listing_time: s.dated.map_or(0, |d| d.listing_time.0),
        settlement_window: s.dated.map(|d| d.settlement_window.0),
        t,
        id: s.id.0,
    }
}

/// `SimTime` as a wire digit string.
#[must_use]
pub const fn t(t: SimTime) -> Digits {
    Digits(t.0)
}

impl Mirror {
    /// A mirror from the hub's snapshot.
    #[must_use]
    pub const fn new(state: ViewState, trades_kept: usize) -> Self {
        Self {
            state,
            trades_kept,
            in_release: false,
            def_of: BTreeMap::new(),
        }
    }

    /// The view.
    #[must_use]
    pub const fn state(&self) -> &ViewState {
        &self.state
    }

    /// The feed has released: before its first release of the run the view
    /// is empty, and says nothing about which instruments exist (QA P49).
    #[must_use]
    pub const fn released(&self) -> bool {
        self.state.release_t.is_some()
    }

    /// True between two releases: a snapshot may be served now.
    #[must_use]
    pub const fn at_boundary(&self) -> bool {
        !self.in_release
    }

    /// The last release, as `(feedSeq, releaseT)`.
    #[must_use]
    pub fn release(&self) -> (Digits, Digits) {
        (
            Digits(self.state.feed_seq),
            Digits(self.state.release_t.map_or(0, |x| x.0)),
        )
    }

    /// Applies one released message, as the hub applied it to its view.
    pub fn apply(&mut self, m: &MdMessage) {
        let st = &mut self.state;
        match m {
            MdMessage::ReleaseEnd {
                feed_seq,
                release_t,
            } => {
                st.feed_seq = *feed_seq;
                st.release_t = Some(*release_t);
                self.in_release = false;
                return;
            }
            // The run is sealed: nothing more comes; the view stays at its
            // last release.
            MdMessage::Sealed { .. } => {
                self.in_release = false;
                return;
            }
            MdMessage::Definition { def_seq, spec, .. } => {
                st.def_seq = *def_seq;
                self.def_of.insert(spec.spec().id, *def_seq);
                st.instruments
                    .entry(spec.spec().id)
                    .or_insert_with(|| InstrumentView {
                        spec: spec.clone(),
                        status: InstrumentStatus::Active,
                        levels: BTreeMap::new(),
                        queues: BTreeMap::new(),
                        mark: None,
                        open_interest: None,
                        funding: None,
                        trades: VecDeque::new(),
                        inst_seq: 0,
                    });
            }
            MdMessage::Status {
                def_seq,
                instrument,
                status,
                ..
            } => {
                st.def_seq = *def_seq;
                self.def_of.insert(*instrument, *def_seq);
                if let Some(i) = st.instruments.get_mut(instrument) {
                    i.status = *status;
                }
            }
            MdMessage::BookDelta {
                inst_seq,
                instrument,
                levels,
                queues,
            } => {
                if let Some(i) = st.instruments.get_mut(instrument) {
                    i.inst_seq = *inst_seq;
                    for (n, (side, price, qty)) in levels.iter().enumerate() {
                        let key = (*side, *price);
                        if qty.0 == 0 {
                            i.levels.remove(&key);
                            i.queues.remove(&key);
                        } else {
                            i.levels.insert(key, *qty);
                            i.queues
                                .insert(key, queues.get(n).cloned().unwrap_or_default());
                        }
                    }
                }
            }
            MdMessage::Trade {
                inst_seq, trade, ..
            } => {
                if let Some(i) = st.instruments.get_mut(&trade.instrument) {
                    i.inst_seq = *inst_seq;
                    i.trades.push_back(*trade);
                    while i.trades.len() > self.trades_kept {
                        i.trades.pop_front();
                    }
                }
            }
            MdMessage::Mark {
                inst_seq,
                mark,
                open_interest,
                ..
            } => {
                if let Some(i) = st.instruments.get_mut(&mark.instrument) {
                    i.inst_seq = *inst_seq;
                    i.mark = Some(*mark);
                    i.open_interest = *open_interest;
                }
            }
            MdMessage::Funding {
                inst_seq, funding, ..
            } => {
                if let Some(i) = st.instruments.get_mut(&funding.instrument) {
                    i.inst_seq = *inst_seq;
                    i.funding = Some(funding.clone());
                }
            }
            MdMessage::Index { ref_seq, index, .. } => {
                st.ref_seq = *ref_seq;
                st.index = Some(*index);
            }
            MdMessage::Forward {
                ref_seq, forward, ..
            } => {
                st.ref_seq = *ref_seq;
                st.forwards.insert(forward.expiry, *forward);
            }
            MdMessage::Fixing {
                ref_seq, fixing, ..
            } => {
                st.ref_seq = *ref_seq;
                st.fixings.entry(fixing.expiry).or_default().push(*fixing);
            }
            MdMessage::Settlement {
                ref_seq,
                expiry,
                price,
                ..
            } => {
                st.ref_seq = *ref_seq;
                st.settlements.insert(*expiry, *price);
                // The settlement price stands for both, as in the hub's view.
                st.forwards.remove(expiry);
                st.fixings.remove(expiry);
            }
        }
        self.in_release = true;
    }

    // ----- snapshots (13.4), from the view at the last release -----

    /// The definition of `id` as listed (`defSeq` of the view, 13.4: the
    /// instrument's last definition or status change is at most it).
    #[must_use]
    pub fn definition(&self, id: InstrumentId) -> Option<Server> {
        let (feed_seq, release_t) = self.release();
        let i = self.state.instruments.get(&id)?;
        // Known from this connection's stream, or, for an instrument the
        // snapshot already held, the view's counter (never older than any
        // of its changes).
        let def_seq = self.def_of.get(&id).copied().unwrap_or(self.state.def_seq);
        Some(definition(
            i,
            Digits(def_seq),
            feed_seq,
            release_t,
            release_t,
        ))
    }

    /// Every definition, in id order.
    #[must_use]
    pub fn definitions(&self) -> Vec<Server> {
        self.state
            .instruments
            .keys()
            .filter_map(|id| self.definition(*id))
            .collect()
    }

    /// The book snapshot of `id`, in parts of at most `part_levels` levels;
    /// each level with its orders when `orders` (ADR 0032).
    #[must_use]
    pub fn book(&self, id: InstrumentId, part_levels: usize, orders: bool) -> Option<Vec<Server>> {
        let (feed_seq, release_t) = self.release();
        let i = self.state.instruments.get(&id)?;
        let mut bids: Vec<Level> = Vec::new();
        let mut asks: Vec<Level> = Vec::new();
        for ((side, price), qty) in &i.levels {
            let mut l = level(*side, price.0, qty.0);
            if orders {
                l.orders = Some(level_orders(i.queues.get(&(*side, *price))));
            }
            if matches!(side, Side::Buy) {
                bids.push(l);
            } else {
                asks.push(l);
            }
        }
        // Best first per side: bids descending, asks ascending.
        bids.reverse();
        let all: Vec<Level> = bids.into_iter().chain(asks).collect();
        let per = part_levels.max(1);
        let chunks: Vec<Vec<Level>> = if all.is_empty() {
            vec![Vec::new()]
        } else {
            all.chunks(per).map(<[Level]>::to_vec).collect()
        };
        let n = chunks.len();
        Some(
            chunks
                .into_iter()
                .enumerate()
                .map(|(k, levels)| Server::BookSnapshot {
                    feed_seq,
                    release_t,
                    instrument: id.0,
                    inst_seq: Digits(i.inst_seq),
                    part: u32::try_from(k).unwrap_or(u32::MAX),
                    last_part: k + 1 == n,
                    levels,
                })
                .collect(),
        )
    }

    /// The last mark and the last funding rate of `id`, if the view holds
    /// them, sent right after its book snapshot (13.8.2) with the
    /// snapshot's `instSeq`: a client that subscribes between two funding
    /// events (every 8 simulated hours by default) or two marks shows them
    /// at once. A client applies a mark or funding message at the held
    /// `instSeq` without moving it (13.7).
    #[must_use]
    pub fn last_values(&self, id: InstrumentId) -> Vec<Server> {
        let (feed_seq, release_t) = self.release();
        let Some(i) = self.state.instruments.get(&id) else {
            return Vec::new();
        };
        let inst_seq = Digits(i.inst_seq);
        let mut out = Vec::new();
        if let Some(mark) = &i.mark {
            out.push(Server::Mark {
                feed_seq,
                release_t,
                instrument: id.0,
                inst_seq,
                event_t: t(mark.t),
                value: mark.value.into(),
                open_interest: i.open_interest.map(Digits),
                predicted_funding: None,
                greeks: None,
            });
        }
        if let Some(funding) = &i.funding {
            out.push(Server::FundingRate {
                feed_seq,
                release_t,
                instrument: id.0,
                inst_seq,
                event_t: t(funding.t),
                rate: funding.rate.into(),
                premium: funding.premium.into(),
                interest: funding.interest.into(),
                mark: funding.mark.into(),
            });
        }
        out
    }

    /// The reference snapshot.
    #[must_use]
    pub fn reference(&self) -> Server {
        let (feed_seq, release_t) = self.release();
        let st = &self.state;
        Server::RefSnapshot {
            feed_seq,
            release_t,
            ref_seq: Digits(st.ref_seq),
            index: st.index.map(|i| IndexPoint {
                event_t: t(i.t),
                value: i.value.into(),
                stale: i.stale,
            }),
            forwards: st
                .forwards
                .values()
                .map(|f| ForwardPoint {
                    expiry: t(f.expiry),
                    event_t: t(f.t),
                    value: f.forward.value.into(),
                })
                .collect(),
            fixings: st
                .fixings
                .values()
                .flatten()
                .map(|f| FixingPoint {
                    expiry: t(f.expiry),
                    k: Digits(f.k),
                    value: f.value.into(),
                })
                .collect(),
        }
    }
}

fn level(side: Side, price: u128, qty: u64) -> Level {
    Level {
        side: side_name(side).to_owned(),
        price: Digits128(price),
        qty: Digits(qty),
        orders: None,
    }
}

/// The orders of a level on the wire.
pub(crate) fn level_orders(queue: Option<&Queue>) -> Vec<LevelOrder> {
    queue
        .iter()
        .flat_map(|q| q.iter())
        .map(|o| LevelOrder {
            order_id: Digits(o.order.0),
            qty: Digits(o.qty.0),
        })
        .collect()
}

/// `Buy` is the bid side.
#[must_use]
pub const fn side_name(side: Side) -> &'static str {
    match side {
        Side::Buy => "bid",
        Side::Sell => "ask",
    }
}

/// The wire name of a status.
#[must_use]
pub const fn status_name(status: InstrumentStatus) -> &'static str {
    match status {
        InstrumentStatus::Active => "Active",
        InstrumentStatus::Halted => "Halted",
        InstrumentStatus::Settling => "Settling",
        InstrumentStatus::Expired => "Expired",
    }
}

fn definition(
    i: &InstrumentView,
    def_seq: Digits,
    feed_seq: Digits,
    release_t: Digits,
    event_t: Digits,
) -> Server {
    spec_frame(&i.spec, i.status, def_seq, feed_seq, release_t, event_t)
}

fn spec_frame(
    v: &ValidatedSpec,
    status: InstrumentStatus,
    def_seq: Digits,
    feed_seq: Digits,
    release_t: Digits,
    event_t: Digits,
) -> Server {
    let s = v.spec();
    let (kind, strike, put_call) = match s.kind {
        InstrumentKind::Spot => ("Spot", 0, "None"),
        InstrumentKind::Future => ("Future", 0, "None"),
        InstrumentKind::Perpetual => ("Perpetual", 0, "None"),
        InstrumentKind::Option { strike, right } => (
            "Option",
            strike,
            match right {
                OptionRight::Call => "Call",
                OptionRight::Put => "Put",
            },
        ),
    };
    Server::InstrumentDefinition {
        feed_seq,
        release_t,
        def_seq,
        event_t,
        instrument: s.id.0,
        symbol: s.symbol.clone(),
        kind: kind.to_owned(),
        underlying: s.underlying.to_string(),
        quote: s.quote.to_string(),
        settlement: s.settlement.to_string(),
        contract_size: s.contract_size.into(),
        tick: s.tick.into(),
        lot: s.lot.into(),
        min_qty: Digits(s.min_qty.0),
        max_qty: Digits(s.max_qty.0),
        fee_schedule: s.fee_schedule.0,
        expiry: Digits(s.dated.map_or(0, |d| d.expiry.0)),
        listing_time: Digits(s.dated.map_or(0, |d| d.listing_time.0)),
        settlement_window: s.dated.map(|d| Digits(d.settlement_window.0)),
        strike: Published::new(strike.to_string())
            .unwrap_or_else(|_| Published::from(xynthex_types::Decimal::ZERO)),
        put_call: put_call.to_owned(),
        status: status_name(status).to_owned(),
    }
}

/// The wire frame of one released message, given the release it belongs
/// to (`feedSeq`, `releaseT`: the hub sends them at the release end, so
/// the edge buffers a release's messages until then).
#[must_use]
pub fn frame(m: &MdMessage, feed_seq: Digits, release_t: Digits) -> Server {
    match m {
        MdMessage::Definition {
            def_seq,
            event_t,
            spec,
        } => spec_frame(
            spec,
            InstrumentStatus::Active,
            Digits(*def_seq),
            feed_seq,
            release_t,
            t(*event_t),
        ),
        MdMessage::Status {
            def_seq,
            event_t,
            instrument,
            status,
        } => Server::InstrumentStatus {
            feed_seq,
            release_t,
            def_seq: Digits(*def_seq),
            event_t: t(*event_t),
            instrument: instrument.0,
            status: status_name(*status).to_owned(),
        },
        MdMessage::BookDelta {
            inst_seq,
            instrument,
            levels,
            queues: _,
        } => Server::BookDelta {
            feed_seq,
            release_t,
            instrument: instrument.0,
            inst_seq: Digits(*inst_seq),
            levels: levels.iter().map(|(s, p, q)| level(*s, p.0, q.0)).collect(),
        },
        MdMessage::Trade {
            inst_seq,
            event_t,
            trade,
        } => Server::Trade {
            feed_seq,
            release_t,
            instrument: trade.instrument.0,
            inst_seq: Digits(*inst_seq),
            event_t: t(*event_t),
            trade_id: Digits(trade.id.0),
            price: Digits128(trade.price.0),
            qty: Digits(trade.qty.0),
            taker_side: side_name(trade.taker_side).to_owned(),
        },
        MdMessage::Mark {
            inst_seq,
            event_t,
            mark,
            open_interest,
        } => Server::Mark {
            feed_seq,
            release_t,
            instrument: mark.instrument.0,
            inst_seq: Digits(*inst_seq),
            event_t: t(*event_t),
            value: mark.value.into(),
            open_interest: open_interest.map(Digits),
            predicted_funding: None,
            greeks: None,
        },
        MdMessage::Funding {
            inst_seq,
            event_t,
            funding,
        } => Server::FundingRate {
            feed_seq,
            release_t,
            instrument: funding.instrument.0,
            inst_seq: Digits(*inst_seq),
            event_t: t(*event_t),
            rate: funding.rate.into(),
            premium: funding.premium.into(),
            interest: funding.interest.into(),
            mark: funding.mark.into(),
        },
        MdMessage::Index {
            ref_seq,
            event_t,
            index,
        } => Server::IndexValue {
            feed_seq,
            release_t,
            ref_seq: Digits(*ref_seq),
            event_t: t(*event_t),
            value: index.value.into(),
            stale: index.stale,
        },
        MdMessage::Forward {
            ref_seq,
            event_t,
            forward,
        } => Server::OptionForward {
            feed_seq,
            release_t,
            ref_seq: Digits(*ref_seq),
            event_t: t(*event_t),
            expiry: t(forward.expiry),
            value: forward.forward.value.into(),
        },
        MdMessage::Fixing {
            ref_seq,
            event_t,
            fixing,
        } => Server::Fixing {
            feed_seq,
            release_t,
            ref_seq: Digits(*ref_seq),
            event_t: t(*event_t),
            expiry: t(fixing.expiry),
            k: Digits(fixing.k),
            value: fixing.value.into(),
        },
        MdMessage::Settlement {
            ref_seq,
            event_t,
            expiry,
            price,
        } => Server::Settlement {
            feed_seq,
            release_t,
            ref_seq: Digits(*ref_seq),
            event_t: t(*event_t),
            expiry: t(*expiry),
            price: (*price).into(),
        },
        MdMessage::ReleaseEnd {
            feed_seq,
            release_t,
        } => Server::ReleaseEnd {
            feed_seq: Digits(*feed_seq),
            release_t: t(*release_t),
        },
        MdMessage::Sealed { feed_seq, .. } => Server::RunEnded {
            feed_seq: Digits(*feed_seq),
        },
    }
}

/// Which instrument a message is about, if any.
#[must_use]
pub fn instrument_of(m: &MdMessage) -> Option<InstrumentId> {
    match m {
        MdMessage::Definition { spec, .. } => Some(spec.spec().id),
        MdMessage::Status { instrument, .. } | MdMessage::BookDelta { instrument, .. } => {
            Some(*instrument)
        }
        MdMessage::Trade { trade, .. } => Some(trade.instrument),
        MdMessage::Mark { mark, .. } => Some(mark.instrument),
        MdMessage::Funding { funding, .. } => Some(funding.instrument),
        _ => None,
    }
}

#[cfg(test)]
mod rest_tests {
    use super::*;
    use xynthex_core::reference::IndexEvent;
    use xynthex_types::Decimal;

    #[test]
    fn rest_changes_only_at_a_release_end() {
        let mut v = RestView::new(ViewState::default(), 10);
        let index = MdMessage::Index {
            ref_seq: 1,
            event_t: SimTime(5),
            index: IndexEvent {
                t: SimTime(5),
                value: Decimal::ONE,
                stale: false,
                stale_count: 0,
            },
        };
        assert!(!v.push(Arc::new(index)));
        assert_eq!(
            v.mirror().state().ref_seq,
            0,
            "mid release: the last boundary"
        );
        assert!(v.push(Arc::new(MdMessage::ReleaseEnd {
            feed_seq: 9,
            release_t: SimTime(6),
        })));
        assert_eq!(v.mirror().state().ref_seq, 1);
        assert_eq!(v.mirror().state().feed_seq, 9);
    }

    /// QA P17: a settled expiry has no forward left in the view, as in the
    /// snapshots of the hub; the other expiries keep theirs.
    #[test]
    fn a_settled_expiry_has_no_forward() {
        use xynthex_core::reference::{ForwardRule, MarkForward};
        let mut m = Mirror::new(ViewState::default(), 10);
        for (ref_seq, expiry) in [(1, SimTime(10)), (2, SimTime(20))] {
            m.apply(&MdMessage::Forward {
                ref_seq,
                event_t: SimTime(5),
                forward: xynthex_core::venue::ForwardEvent {
                    t: SimTime(5),
                    expiry,
                    forward: MarkForward {
                        value: Decimal::ONE,
                        rule: ForwardRule::SameExpiry,
                    },
                },
            });
        }
        m.apply(&MdMessage::Settlement {
            ref_seq: 3,
            event_t: SimTime(10),
            expiry: SimTime(10),
            price: Decimal::ONE,
        });
        let left: Vec<_> = m.state().forwards.keys().copied().collect();
        assert_eq!(left, [SimTime(20)]);
    }

    /// A trade reaches the candles at its release end, and the store
    /// outlives the view it came from (the mirror's resubscribe).
    #[test]
    fn candles_fill_at_the_release_end_and_carry_over() {
        use xynthex_core::orders::Side;
        use xynthex_core::outputs::Trade;
        use xynthex_gateway::candles::{CANDLES_PER_PAGE, CandleQuery, CandleStore};
        use xynthex_types::{InstrumentId, Lots, OrderId, Ticks, TradeId};
        let i = InstrumentId(3);
        let all = CandleQuery {
            tf_s: 1,
            from: 0,
            to: u64::MAX,
            limit: CANDLES_PER_PAGE,
        };
        let trade = |id: u64, t: u64, seq: u64| MdMessage::Trade {
            inst_seq: seq,
            event_t: SimTime(t),
            trade: Trade {
                id: TradeId(id),
                instrument: i,
                price: Ticks(10),
                qty: Lots(2),
                taker_side: Side::Buy,
                maker: OrderId(1),
                taker: OrderId(2),
            },
        };
        let end = |seq: u64| MdMessage::ReleaseEnd {
            feed_seq: seq,
            release_t: SimTime(seq),
        };
        let mut v = RestView::with_candles(ViewState::default(), 10, CandleStore::new(60));
        assert!(!v.push(Arc::new(trade(1, 1_000_000_000, 4))));
        assert!(v.candles().query(i, &all).is_none(), "mid release: nothing");
        assert!(v.push(Arc::new(end(1))));
        assert_eq!(v.candles().query(i, &all).unwrap().cut.inst_seq, 4);
        // The view goes; a new one from a new snapshot keeps the store.
        let mut carried = v.into_candles();
        carried.mark_gap();
        let mut w = RestView::with_candles(ViewState::default(), 10, carried);
        assert!(!w.push(Arc::new(trade(2, 2_000_000_000, 9))));
        assert!(w.push(Arc::new(end(2))));
        let page = w.candles().query(i, &all).unwrap();
        assert_eq!(page.bars.len(), 2);
        assert_eq!(page.cut.total_volume, 4);
        assert_eq!(page.cut.inst_seq, 9);
        assert!(!w.candles().complete());
    }
}
