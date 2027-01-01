//! What an operator sees of a run (ADR 0033 section 6): the actors as
//! configured ([`actors`]) and, once a simulated second, what every account
//! has ([`Board`]).
//!
//! The board reads the venue's outputs as the host routes them and writes
//! to a [`VenueState`] that nothing in the run reads, so a run's records and
//! hashes are the same with it and without. Only a change an administrator
//! makes in the run under way reads the board itself: which orders and
//! positions an actor that stops still has.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use xynthex_agents::desk_mm::HedgeBook;
use xynthex_agents::linear_mm::LinearBook;
use xynthex_agents::relation_arb::Relation;
use xynthex_agents::signal_taker::Signal;
use xynthex_core::ledger::collateral::{AccountState, CollateralView};
use xynthex_core::liquidation::{LiquidationRecord, Outcome};
use xynthex_core::orders::{Owner, Side};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::reference::MarkEvent;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::feed::LatencyModel;
use xynthex_gateway::feeds::PositionBook;
use xynthex_types::{
    AccountId, Decimal, InstrumentId, InstrumentKind, OrderId, SessionId, SimDuration, SimTime,
    Ticks, ValidatedSpec,
};
use xynthex_ws::render::{outcome as outcome_name, position_side};
use xynthex_ws::venue_state::{
    AccountLine, Actor, BooksLine, EdgeLine, Family, LiquidationLine, Param, PositionLine,
    QuoteLine, VenueNow, VenueState,
};
use xynthex_ws::wire::{Digits, Published};

use crate::desks::{DeskLayout, desk_names, option_delta};
use crate::rfull::{
    ARB, LMM_FIRST, NOISE_FIRST, OMM_FIRST, RELARB, RFullConfig, agent_params_of, extra_makers,
    linear_book,
};
use crate::rm2::Out;
use crate::takers::{
    ArbLatency, KindWeights, LIMIT_FIRST, PARITY_FIRST, RELATION_FIRST, SIGNAL_FIRST, VALUE_FIRST,
};

const PUBLISH_EVERY: SimDuration = SimDuration(1_000_000_000);
/// USDC of one cash quantum: 10^-6.
const CASH_SCALE: u32 = 6;
/// Decimals of a net delta in XYZ.
const DELTA_PLACES: u32 = 6;
/// Decimals of how far a quote is from the middle, in basis points.
const BPS_PLACES: u32 = 2;

// ----- the accounts, live -----

/// A view and the index it was valued at.
#[derive(Debug, Clone, Copy)]
struct Seen {
    view: CollateralView,
    index: Decimal,
}

/// The deposits of an account less its withdrawals.
#[derive(Debug, Default, Clone, Copy)]
struct Deposits {
    cash: i128,
    base: i128,
    /// Both in USDC, the XYZ of each at the index of its moment.
    value: Decimal,
}

impl Deposits {
    fn add(&mut self, other: Self) {
        self.cash = self.cash.saturating_add(other.cash);
        self.base = self.base.saturating_add(other.base);
        self.value = self.value.saturating_add(other.value);
    }
}

#[derive(Debug, Default)]
struct Line {
    /// The first view of the run, which its result is counted from, and the
    /// last one.
    seen: Option<(Seen, Seen)>,
    /// Since the first view: what it holds already is no deposit of the run.
    deposits: Deposits,
    /// Those the last view does not have yet.
    pending: Deposits,
    open_orders: u64,
    orders: u64,
    rejected: u64,
    requotes: u64,
    trades: u64,
    volume: Decimal,
    liquidated: Option<LiquidationLine>,
    sessions: u32,
}

/// The wall clock, UNIX seconds: what the panel dates its other events by.
fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Line {
    /// The liquidation under way, a new one if there is none: a pass that
    /// left work goes on with the same one at the next view.
    fn liquidation(&mut self) -> &mut LiquidationLine {
        let (count, open) = self
            .liquidated
            .map_or((0, false), |l| (l.count, l.outcome.is_none()));
        if !open {
            self.liquidated = None;
        }
        self.liquidated.get_or_insert_with(|| LiquidationLine {
            count: count.saturating_add(1),
            at: unix_seconds(),
            outcome: None,
        })
    }

    fn liquidation_ended(&mut self, outcome: Outcome) {
        let line = self.liquidation();
        if outcome.ends() {
            line.outcome = Some(outcome_name(outcome));
        }
    }

    fn see(&mut self, view: CollateralView, index: Decimal) {
        let last = Seen { view, index };
        let first = self.seen.map_or(last, |(first, _)| first);
        self.seen = Some((first, last));
        self.deposits.add(std::mem::take(&mut self.pending));
    }

    /// A deposit, or a withdrawal, of `cash` and `base` quanta worth
    /// `value`. The next view is the first that has it.
    fn adjust(&mut self, cash: i128, base: i128, value: Decimal) {
        if self.seen.is_some() {
            self.pending.add(Deposits { cash, base, value });
        }
    }

    /// The equity won or lost since the first view, and the part of it that
    /// is not the index on XYZ: that of the first view and that deposited
    /// since, each from its own moment. `lot` is the XYZ of a base quantum.
    ///
    /// The second one values the XYZ as the venue does, to the quantum, so
    /// it is exactly 0 for who never traded nor had a derivative.
    fn result(&self, lot: Decimal) -> (Decimal, Decimal) {
        let Some((first, last)) = self.seen else {
            return (Decimal::ZERO, Decimal::ZERO);
        };
        let d = &self.deposits;
        let won = cash(last.view.equity.saturating_sub(first.view.equity));
        let worth = |quanta: i128, index: Decimal| {
            xyz(quanta, lot).saturating_mul(index).round_dp(CASH_SCALE)
        };
        let held = first.view.xyz;
        let moved =
            worth(held.saturating_add(d.base), last.index).saturating_sub(worth(held, first.index));
        (
            won.saturating_sub(d.value),
            won.saturating_sub(cash(d.cash)).saturating_sub(moved),
        )
    }
}

#[derive(Debug)]
struct Book {
    symbol: String,
    kind: InstrumentKind,
    /// XYZ of one lot.
    lot: Decimal,
    /// What an option's delta comes from: its terms, and its last mark.
    option: Option<(ValidatedSpec, Option<MarkEvent>)>,
}

impl Book {
    /// XYZ of delta of one XYZ of it; 0 for an option without a mark.
    fn delta(&self) -> Decimal {
        match &self.option {
            None => Decimal::ONE,
            Some((spec, mark)) => mark
                .as_ref()
                .and_then(|m| option_delta(spec, m))
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Flow {
    open_orders: u64,
    orders: u64,
    trades: u64,
    volume: Decimal,
}

/// An order in a book.
#[derive(Debug, Clone, Copy)]
struct Open {
    account: AccountId,
    /// Its place in [`KINDS`].
    kind: usize,
    instrument: InstrumentId,
    side: Side,
    price: Ticks,
}

/// The run's accounts and books as its outputs leave them.
#[derive(Debug)]
pub struct Board {
    out: Arc<VenueState>,
    lines: BTreeMap<AccountId, Line>,
    books: BTreeMap<InstrumentId, Book>,
    flows: [Flow; KINDS.len()],
    orders: BTreeMap<OrderId, Open>,
    sessions: BTreeMap<SessionId, AccountId>,
    positions: PositionBook,
    /// XYZ of one base quantum: the spot lot.
    base: Decimal,
    index: Decimal,
    next: SimTime,
    /// The net delta each market maker that hedges goes by, and its hedges.
    desks: BTreeMap<AccountId, (Decimal, u64)>,
    /// What the best package of each arbitrageur leaves, and what it has to
    /// leave more than.
    edges: BTreeMap<AccountId, (Option<Decimal>, Decimal)>,
    hidden: BTreeSet<AccountId>,
}

const KINDS: [&str; 4] = ["spot", "perpetual", "future", "option"];

const fn kind_at(kind: InstrumentKind) -> usize {
    match kind {
        InstrumentKind::Spot => 0,
        InstrumentKind::Perpetual => 1,
        InstrumentKind::Future => 2,
        InstrumentKind::Option { .. } => 3,
    }
}

/// USDC as published.
fn usdc(value: Decimal) -> Published {
    let mut value = value.round_dp(CASH_SCALE);
    value.rescale(CASH_SCALE);
    value.into()
}

/// `quanta` of USDC; the bound if it does not fit.
fn cash(quanta: i128) -> Decimal {
    Decimal::try_from_i128_with_scale(quanta, CASH_SCALE).unwrap_or(if quanta < 0 {
        Decimal::MIN
    } else {
        Decimal::MAX
    })
}

fn xyz(lots: i128, lot: Decimal) -> Decimal {
    Decimal::try_from_i128_with_scale(lots, 0)
        .ok()
        .and_then(|l| l.checked_mul(lot))
        .unwrap_or_default()
}

impl Board {
    /// A board that writes to `out`.
    #[must_use]
    pub fn new(out: Arc<VenueState>) -> Self {
        Self {
            out,
            lines: BTreeMap::new(),
            books: BTreeMap::new(),
            flows: [Flow::default(); KINDS.len()],
            orders: BTreeMap::new(),
            sessions: BTreeMap::new(),
            positions: PositionBook::default(),
            base: Decimal::ONE,
            index: Decimal::ZERO,
            next: SimTime(0),
            desks: BTreeMap::new(),
            edges: BTreeMap::new(),
            hidden: BTreeSet::new(),
        }
    }

    /// Whether the outputs of `t` may be written: what comes from outside
    /// them is wanted only then.
    #[must_use]
    pub fn due(&self, t: SimTime) -> bool {
        t >= self.next
    }

    /// The net delta in XYZ and the hedges of the desks, by account, as
    /// their agents have them.
    pub fn set_desks(&mut self, desks: impl IntoIterator<Item = (u32, (Decimal, u64))>) {
        self.desks
            .extend(desks.into_iter().map(|(id, of)| (AccountId(id), of)));
    }

    /// What each arbitrageur that is on waits for, by account: what its best
    /// package left at its last look, and what one has to leave more than.
    pub fn set_edges(
        &mut self,
        edges: impl IntoIterator<Item = (u32, (Option<Decimal>, Decimal))>,
    ) {
        self.edges = edges
            .into_iter()
            .map(|(id, of)| (AccountId(id), of))
            .collect();
    }

    /// The accounts that start the run in hedge mode (ADR 0028).
    #[must_use]
    pub fn with_hedged(mut self, accounts: impl IntoIterator<Item = AccountId>) -> Self {
        self.positions.set_hedged(accounts);
        self
    }

    /// What has no actor yet is not shown: `hidden` are the reserve accounts
    /// of the run (ADR 0033).
    #[must_use]
    pub fn with_hidden(mut self, hidden: impl IntoIterator<Item = AccountId>) -> Self {
        self.hidden.extend(hidden);
        self
    }

    /// `account` has an actor from now on.
    pub(crate) fn unhide(&mut self, account: AccountId) {
        self.hidden.remove(&account);
    }

    /// `account` goes by what the venue says of it: its agent that hedges is
    /// off.
    pub(crate) fn forget_desk(&mut self, account: AccountId) {
        self.desks.remove(&account);
    }

    /// The open orders of `account`, ascending.
    pub(crate) fn open_orders(&self, account: AccountId) -> Vec<OrderId> {
        let orders = self.orders.iter();
        let own = orders.filter(|(_, o)| o.account == account);
        own.map(|(id, _)| *id).collect()
    }

    /// The net positions of `account` in lots, spot as what it traded in the
    /// run, each with its XYZ a lot.
    pub(crate) fn nets(&self, account: AccountId) -> Vec<(InstrumentId, i64, Decimal)> {
        let nets = self.positions.nets(account);
        nets.filter_map(|(id, q)| Some((id, q, self.books.get(&id)?.lot)))
            .collect()
    }

    fn account_of(&self, owner: Owner) -> Option<AccountId> {
        match owner {
            // Each agent trades for the account of the same number.
            Owner::Agent(a) => Some(AccountId(a.0)),
            Owner::Session(s) => self.sessions.get(&s).copied(),
            Owner::Liquidation => None,
        }
    }

    /// Of each account that quotes and has not traded, the quote nearest to
    /// the best one of its book.
    fn quotes(&self) -> BTreeMap<AccountId, QuoteLine> {
        let idle = |o: &&Open| self.lines.get(&o.account).is_some_and(|l| l.trades == 0);
        if !self.orders.values().any(|o| idle(&o)) {
            return BTreeMap::new();
        }
        let mut tops: BTreeMap<InstrumentId, [Option<u128>; 2]> = BTreeMap::new();
        for o in self.orders.values() {
            let [bid, ask] = tops.entry(o.instrument).or_default();
            match o.side {
                Side::Buy => *bid = (*bid).max(Some(o.price.0)),
                Side::Sell => *ask = Some(ask.map_or(o.price.0, |a| a.min(o.price.0))),
            }
        }
        let mut near: BTreeMap<AccountId, (Decimal, QuoteLine)> = BTreeMap::new();
        for o in self.orders.values().filter(idle) {
            let Some([Some(bid), Some(ask)]) = tops.get(&o.instrument).copied() else {
                continue;
            };
            // Twice the middle, and twice how far each is from it.
            let middle = bid.saturating_add(ask);
            let of = |far: u128| {
                let far = Decimal::from(far).checked_mul(Decimal::from(10_000))?;
                far.checked_div(Decimal::from(middle))
            };
            let far = o.price.0.saturating_mul(2).abs_diff(middle);
            let (Some(own), Some(best)) = (of(far), of(ask.saturating_sub(bid))) else {
                continue;
            };
            let gap = own.saturating_sub(best);
            if near.get(&o.account).is_some_and(|(least, _)| *least <= gap) {
                continue;
            }
            let Some(book) = self.books.get(&o.instrument) else {
                continue;
            };
            let line = QuoteLine {
                symbol: book.symbol.clone(),
                own: own.round_dp(BPS_PLACES).normalize().into(),
                best: best.round_dp(BPS_PLACES).normalize().into(),
            };
            near.insert(o.account, (gap, line));
        }
        near.into_iter().map(|(a, (_, line))| (a, line)).collect()
    }

    fn traded(&mut self, account: AccountId, instrument: InstrumentId, lots: u64) {
        let Some(book) = self.books.get(&instrument) else {
            return;
        };
        let line = self.lines.entry(account).or_default();
        line.trades += 1;
        line.volume = line.volume.saturating_add(xyz(i128::from(lots), book.lot));
    }

    fn core(&mut self, output: &CoreOutput) {
        match output {
            CoreOutput::Accepted {
                order,
                owner,
                instrument,
                limit,
                side,
                ..
            } => {
                let kind = self.books.get(instrument).map(|b| kind_at(b.kind));
                if let (Some(account), Some(kind)) = (self.account_of(*owner), kind) {
                    let open = Open {
                        account,
                        kind,
                        instrument: *instrument,
                        side: *side,
                        price: *limit,
                    };
                    self.orders.insert(*order, open);
                    let line = self.lines.entry(account).or_default();
                    line.orders += 1;
                    line.open_orders += 1;
                    self.flows[kind].orders += 1;
                    self.flows[kind].open_orders += 1;
                }
            }
            CoreOutput::Replaced { order, price, .. } => {
                if let Some(open) = self.orders.get_mut(order) {
                    open.price = *price;
                    self.lines.entry(open.account).or_default().requotes += 1;
                }
            }
            CoreOutput::Rejected { owner, .. } => {
                if let Some(account) = self.account_of(*owner) {
                    self.lines.entry(account).or_default().rejected += 1;
                }
            }
            CoreOutput::Done { order, .. } => {
                if let Some(Open { account, kind, .. }) = self.orders.remove(order) {
                    let line = self.lines.entry(account).or_default();
                    line.open_orders = line.open_orders.saturating_sub(1);
                    let flow = &mut self.flows[kind];
                    flow.open_orders = flow.open_orders.saturating_sub(1);
                }
            }
            CoreOutput::Fill(f) => self.traded(f.account, f.instrument, f.qty.0),
            CoreOutput::Trade(t) => {
                if let Some(book) = self.books.get(&t.instrument) {
                    let flow = &mut self.flows[kind_at(book.kind)];
                    flow.trades += 1;
                    flow.volume = flow
                        .volume
                        .saturating_add(xyz(i128::from(t.qty.0), book.lot));
                }
            }
            _ => {}
        }
    }

    /// Reads the outputs of one input, and writes the state when its second
    /// is over: at the collateral step, whose views are all of one instant.
    pub fn observe(&mut self, t: SimTime, outputs: &[Out]) {
        let mut views = false;
        for o in outputs {
            self.positions.on_output(&o.0);
            match &o.0 {
                VenueOutput::Core(c) => self.core(c),
                VenueOutput::Collateral(view) => {
                    self.lines
                        .entry(view.account)
                        .or_default()
                        .see(*view, self.index);
                    views = true;
                }
                VenueOutput::Index(i) => self.index = i.value,
                VenueOutput::Listed(spec, _, _) => {
                    let s = spec.spec();
                    let lot = s.lot.saturating_mul(s.contract_size);
                    if s.kind == InstrumentKind::Spot {
                        self.base = lot;
                    }
                    let (symbol, kind) = (s.symbol.clone(), s.kind);
                    let option =
                        matches!(kind, InstrumentKind::Option { .. }).then(|| (spec.clone(), None));
                    let book = Book {
                        symbol,
                        kind,
                        lot,
                        option,
                    };
                    self.books.insert(s.id, book);
                }
                VenueOutput::Mark(m) => {
                    if let Some(Book {
                        option: Some((_, mark)),
                        ..
                    }) = self.books.get_mut(&m.instrument)
                    {
                        *mark = Some(*m);
                    }
                }
                VenueOutput::Expiry(e) => {
                    for s in &e.settlements {
                        self.books.remove(&s.instrument);
                    }
                }
                VenueOutput::AccountAdjusted(a) => {
                    let base = xyz(a.base, self.base).saturating_mul(self.index);
                    let line = self.lines.entry(a.account).or_default();
                    line.adjust(a.cash, a.base, cash(a.cash).saturating_add(base));
                }
                VenueOutput::SessionOpened { session, account } => {
                    self.sessions.insert(*session, *account);
                    self.lines.entry(*account).or_default().sessions += 1;
                }
                VenueOutput::SessionClosed { session, .. } => {
                    if let Some(account) = self.sessions.remove(session) {
                        let line = self.lines.entry(account).or_default();
                        line.sessions = line.sessions.saturating_sub(1);
                    }
                }
                VenueOutput::Liquidation(LiquidationRecord::Started(view)) => {
                    self.lines.entry(view.account).or_default().liquidation();
                }
                VenueOutput::Liquidation(LiquidationRecord::Ended { account, outcome }) => {
                    let line = self.lines.entry(*account).or_default();
                    line.liquidation_ended(*outcome);
                }
                _ => {}
            }
        }
        if views && self.due(t) {
            self.next = SimTime(t.0.saturating_add(PUBLISH_EVERY.0));
            self.out.set(self.now(t));
        }
    }

    /// The state as of `t`: every account a collateral step has seen.
    #[must_use]
    pub fn now(&self, t: SimTime) -> VenueNow {
        let mut interest = [Decimal::ZERO; KINDS.len()];
        let mut instruments = [0_usize; KINDS.len()];
        // Each option's delta once, and only of one somebody holds.
        let mut deltas: BTreeMap<InstrumentId, Decimal> = BTreeMap::new();
        for book in self.books.values() {
            instruments[kind_at(book.kind)] += 1;
        }
        let mut quotes = self.quotes();
        let accounts = self
            .lines
            .iter()
            .filter(|(account, _)| !self.hidden.contains(account))
            .filter_map(|(account, line)| {
                let view = line.seen?.1.view;
                let (change, trading) = line.result(self.base);
                // Spot moves the XYZ balance: it is no position.
                let derivative = |id: &InstrumentId| {
                    let book = self.books.get(id);
                    book.filter(|b| b.kind != InstrumentKind::Spot)
                };
                let mut net = Decimal::ZERO;
                for (id, lots) in self.positions.nets(*account) {
                    let Some(book) = derivative(&id) else {
                        continue;
                    };
                    let quantity = xyz(i128::from(lots), book.lot);
                    if lots != 0 {
                        let delta = *deltas.entry(id).or_insert_with(|| book.delta());
                        net = net.saturating_add(quantity.saturating_mul(delta));
                    }
                    // Every long has its short: one side is the interest.
                    if lots > 0 {
                        let open = &mut interest[kind_at(book.kind)];
                        *open = open.saturating_add(quantity);
                    }
                }
                let desk = self.desks.get(account);
                let net = desk.map_or(net, |d| d.0).round_dp(DELTA_PLACES);
                let rows = self.positions.economics(*account);
                let lines: Vec<_> = rows
                    .iter()
                    .filter_map(|p| {
                        let book = derivative(&p.instrument)?;
                        let quantity = xyz(i128::from(p.position.q), book.lot);
                        Some(PositionLine {
                            symbol: book.symbol.clone(),
                            side: p.leg.map(position_side),
                            quantity: quantity.normalize().into(),
                            entry_price: p.entry_price.map(Published::from),
                            upnl: p.upnl.map(|quanta| usdc(cash(quanta))),
                        })
                    })
                    .collect();
                let edge = self.edges.get(account).filter(|_| line.trades == 0);
                Some(AccountLine {
                    id: account.0,
                    cash: usdc(cash(view.cash_usdc)),
                    base: xyz(view.xyz, self.base).normalize().into(),
                    equity: usdc(cash(view.equity)),
                    change: usdc(change),
                    trading: usdc(trading),
                    state: match view.state {
                        AccountState::Healthy => "healthy",
                        AccountState::ReduceOnly => "reduceOnly",
                        AccountState::Default => "default",
                    },
                    open_orders: Digits(line.open_orders),
                    orders: Digits(line.orders),
                    rejected: Digits(line.rejected),
                    requotes: Digits(line.requotes),
                    trades: Digits(line.trades),
                    volume: line.volume.normalize().into(),
                    liquidated: line.liquidated,
                    sessions: line.sessions,
                    hedge: self.positions.is_hedged(*account),
                    positions: lines.len(),
                    net: net.normalize().into(),
                    hedges: desk.map(|d| Digits(d.1)),
                    quote: quotes.remove(account),
                    edge: edge.map(|(best, above)| EdgeLine {
                        best: best.map(usdc),
                        above: above.normalize().into(),
                    }),
                    lines,
                })
            })
            .collect();
        let books = KINDS
            .iter()
            .enumerate()
            .map(|(n, kind)| BooksLine {
                kind,
                instruments: instruments[n],
                open_orders: Digits(self.flows[n].open_orders),
                orders: Digits(self.flows[n].orders),
                trades: Digits(self.flows[n].trades),
                volume: self.flows[n].volume.normalize().into(),
                open_interest: (n != 0).then(|| interest[n].normalize().into()),
            })
            .collect();
        VenueNow {
            t,
            index: self.index,
            liquidations: self
                .lines
                .values()
                .filter_map(|l| l.liquidated)
                .map(|l| u64::from(l.count))
                .sum(),
            books,
            accounts,
        }
    }
}

// ----- the actors, as configured -----

fn param(name: &'static str, value: impl ToString, unit: &'static str) -> Param {
    Param {
        name,
        value: value.to_string(),
        unit,
    }
}

/// A fraction as basis points.
fn bps(name: &'static str, fraction: Decimal) -> Param {
    let value = fraction.saturating_mul(Decimal::from(10_000)).normalize();
    param(name, value, "bps")
}

/// Thousandths as a percentage.
fn per_mille(name: &'static str, thousandths: impl Into<i64>) -> Param {
    let value = Decimal::new(thousandths.into(), 1).normalize();
    param(name, value, "%")
}

fn time(name: &'static str, d: SimDuration) -> Param {
    let (value, unit) = readable(d);
    param(name, value, unit)
}

/// A duration in the largest of us, ms and s that shows it below 1,000, or
/// in seconds.
fn readable(d: SimDuration) -> (Decimal, &'static str) {
    let ns = Decimal::from(d.0);
    let (scale, unit) = match d.0 {
        0..1_000_000 => (3, "us"),
        1_000_000..1_000_000_000 => (6, "ms"),
        _ => (9, "s"),
    };
    let value = ns.saturating_mul(Decimal::new(1, scale)).normalize();
    (value, unit)
}

fn latency(name: &'static str, model: LatencyModel) -> Param {
    let text = |d| {
        let (value, unit) = readable(d);
        format!("{value} {unit}")
    };
    let value = match model {
        LatencyModel::Fixed(d) => text(d),
        LatencyModel::Exponential { floor, mean } => {
            format!("{} + {} on average", text(floor), text(mean))
        }
    };
    param(name, value, "")
}

fn latencies(l: &ArbLatency) -> [Param; 3] {
    [
        latency("Market data latency", l.market_data),
        time("Order latency", l.orders),
        latency("Report latency", l.reports),
    ]
}

fn book_name(book: LinearBook) -> String {
    match book {
        LinearBook::Spot => "XYZ spot".to_owned(),
        LinearBook::Perpetual => "XYZ-PERP".to_owned(),
        LinearBook::Future { rank } => format!("Future {}", rank + 1),
    }
}

const fn short(book: LinearBook) -> &'static str {
    match book {
        LinearBook::Spot => "spot",
        LinearBook::Perpetual => "perp",
        LinearBook::Future { .. } => "fut",
    }
}

fn instrument_name(id: InstrumentId) -> String {
    linear_book(id).map_or_else(|| "Options".to_owned(), book_name)
}

fn weights_name(w: &KindWeights) -> String {
    let named = [
        (w.spot, "Spot"),
        (w.future, "Futures"),
        (w.perpetual, "Perp"),
        (w.option, "Options"),
    ];
    let names: Vec<_> = named.iter().filter(|n| n.0 > 0).map(|n| n.1).collect();
    names.join(", ")
}

const fn relation_name(r: Relation) -> &'static str {
    match r {
        Relation::CashAndCarry => "Cash and carry",
        Relation::PerpBasis => "Perp basis",
        Relation::Calendar => "Calendar",
        Relation::Synthetic => "Synthetic",
        Relation::Box => "Box",
    }
}

/// `n` as an agent id after `first`.
fn nth(first: u32, n: usize) -> u32 {
    first.saturating_add(u32::try_from(n).unwrap_or(u32::MAX))
}

/// The name of the maker `n` (0 the base one) of `book`.
fn maker_name(book: LinearBook, n: usize) -> String {
    // As the roster's makers of every future (`mm-fut-2.f1`).
    let rank = match book {
        LinearBook::Future { rank } => format!(".f{}", rank + 1),
        _ => String::new(),
    };
    format!("mm-{}-{}{rank}", short(book), n + 1)
}

/// Every actor of a run of `cfg`, by family: the makers of each book, the
/// arbitrageurs, the retail traders and the other takers.
#[must_use]
pub fn actors(cfg: &RFullConfig) -> Vec<Actor> {
    let params = agent_params_of(cfg);
    let mut all = Vec::new();
    let mut seen: Vec<(LinearBook, usize)> = Vec::new();
    for (n, c) in params.linear.per_book(5).into_iter().enumerate() {
        let ladder = cfg.market.map_or(cfg.ladder, |m| m.linear_ladder);
        let size = cfg.market.map_or(c.size, |m| m.linear_size.of(c.book));
        seen.push((c.book, 1));
        all.push(Actor {
            entry: None,
            id: nth(LMM_FIRST, n),
            name: maker_name(c.book, 0),
            family: Family::MarketMaker,
            kind: "Linear",
            book: book_name(c.book),
            params: vec![
                param("Levels", ladder.levels, "a side"),
                param("Step", ladder.step, "ticks"),
                param("Size", size.0, "lots"),
                param("Size step", 0, "lots"),
                bps("Half spread", c.half_spread),
                bps("Skew", c.skew),
                param("Inventory limit", c.limit, "lots"),
                bps("Requote move", Decimal::ZERO),
                time(
                    "Refill",
                    cfg.market.map_or(SimDuration(0), |m| m.linear_refill),
                ),
            ],
        });
    }
    for (id, book, l) in extra_makers(cfg) {
        let n = seen.iter_mut().find(|s| s.0 == book).map_or(0, |s| {
            s.1 += 1;
            s.1 - 1
        });
        all.push(Actor {
            entry: None,
            id,
            name: maker_name(book, n),
            family: Family::MarketMaker,
            kind: "Linear",
            book: book_name(book),
            params: vec![
                param("Levels", l.levels, "a side"),
                param("Step", l.step, "ticks"),
                param("Size", l.size.0, "lots"),
                param("Size step", l.size_step, "lots"),
                bps("Half spread", l.half_spread),
                bps("Skew", l.skew),
                param("Inventory limit", l.limit, "lots"),
                bps("Requote move", l.requote_move),
                time("Refill", l.refill),
                param(
                    "Weight of the fair price",
                    (l.fair_weight * Decimal::ONE_HUNDRED).normalize(),
                    "%",
                ),
                param("Lots past the limit", l.past_limit, "lots"),
            ],
        });
    }
    let o = params.options;
    for n in 0..cfg.options_mms {
        all.push(Actor {
            entry: None,
            id: OMM_FIRST + n,
            name: format!("mm-options-{}", n + 1),
            family: Family::MarketMaker,
            kind: "Options",
            book: "Options".to_owned(),
            params: vec![
                param("Levels", cfg.ladder.levels, "a side"),
                param("Step", cfg.ladder.step, "ticks"),
                param("Size", o.size.0, "lots"),
                bps("Half spread", o.half_spread),
                bps("Skew", o.skew),
                param("Inventory limit", o.limit, "lots a series"),
                bps("Requote move", o.requote_move),
                time("Requote at least every", o.requote_interval),
            ],
        });
    }
    let names = desk_names(&cfg.desks, cfg.options_mms);
    for ((id, name), d) in crate::desks::desk_ids(cfg).zip(names).zip(&cfg.desks) {
        all.push(desk(id, name, d));
    }
    if cfg.arbitrageur {
        all.push(Actor {
            entry: None,
            id: ARB,
            name: "arb-parity-base".to_owned(),
            family: Family::Arbitrageur,
            kind: "Put call parity",
            book: "All".to_owned(),
            params: vec![
                param("Least edge per package", params.arb_tau.normalize(), "USDC"),
                param("Package", params.arb_package.normalize(), "XYZ"),
                time("Deadline", params.arb_deadline),
            ],
        });
    }
    if cfg.relation_arb.is_some() {
        all.push(Actor {
            entry: None,
            id: RELARB,
            name: "arb-relation-base".to_owned(),
            family: Family::Arbitrageur,
            kind: "Relations",
            book: "All".to_owned(),
            params: Vec::new(),
        });
    }
    if let Some(t) = &cfg.takers {
        takers(t, cfg.noise_traders, &mut all);
    }
    all
}

fn desk(id: u32, name: String, d: &DeskLayout) -> Actor {
    let mut params = Vec::new();
    if let Some(l) = &d.linear {
        params.extend([
            param("Levels", l.levels, "a side"),
            param("Step", l.step, "ticks"),
            param("Size", l.size.normalize(), "XYZ"),
            bps("Half spread", l.half_spread),
            bps("Skew", l.skew),
            param("Inventory limit", l.limit.normalize(), "XYZ a book"),
            bps("Requote move", l.requote_move),
            time("Refill", l.refill),
        ]);
    }
    if let Some(o) = &d.options {
        params.extend([
            param("Options size", o.size.0, "lots"),
            bps("Options half spread", o.half_spread),
            bps("Options skew", o.skew),
            param("Options inventory limit", o.limit, "lots a series"),
            bps("Options requote move", o.requote_move),
            time("Options requote at least every", o.requote_interval),
        ]);
    }
    let hedge = match d.hedge.book {
        None => "None",
        Some(HedgeBook::Spot) => "XYZ spot",
        Some(HedgeBook::Perpetual) => "XYZ-PERP",
        Some(HedgeBook::Future) => "Nearest future",
    };
    params.push(param("Delta limit", d.hedge.limit.normalize(), "XYZ"));
    params.push(param("Hedges in", hedge, ""));
    if d.hedge.book.is_some() {
        params.push(param("Hedges past", d.hedge.band.normalize(), "XYZ"));
        params.push(time("Least time between hedges", d.hedge.gap));
    }
    let b = d.books;
    Actor {
        entry: None,
        id,
        name,
        family: Family::MarketMaker,
        kind: "Desk",
        // As the books of a retail trader.
        book: weights_name(&KindWeights {
            spot: u32::from(b.spot),
            future: u32::from(b.future),
            perpetual: u32::from(b.perpetual),
            option: u32::from(b.option),
        }),
        params,
    }
}

fn takers(t: &crate::takers::TakerProfile, noise: u32, all: &mut Vec<Actor>) {
    for (n, p) in t.parity.iter().enumerate() {
        let mut params = vec![
            param("Least edge per package", p.tau.normalize(), "USDC"),
            param("Package", p.package.normalize(), "XYZ"),
            time("Deadline", p.deadline),
            time("Looks every", p.scan),
            param("Packages, at most", p.max_packages, "a run"),
        ];
        params.extend(latencies(&p.latency));
        all.push(Actor {
            entry: None,
            id: nth(PARITY_FIRST, n),
            name: format!("arb-parity-{}", n + 1),
            family: Family::Arbitrageur,
            kind: "Put call parity",
            book: format!("Future {} and its options", p.rank + 1),
            params,
        });
    }
    for (n, r) in t.relation.iter().enumerate() {
        let mut params = vec![
            param("Least edge per package", r.tau.normalize(), "USDC"),
            param("Package", r.package.normalize(), "XYZ"),
            time("Deadline", r.deadline),
            param("Slippage", r.slippage, "ticks"),
            param("Funding intervals held", r.basis_intervals, ""),
            time("Looks every", r.scan),
            param("Packages, at most", r.max_packages, "a run"),
        ];
        params.extend(latencies(&r.latency));
        let names: Vec<_> = r.relations.iter().map(|x| relation_name(*x)).collect();
        all.push(Actor {
            entry: None,
            id: nth(RELATION_FIRST, n),
            name: format!("arb-relation-{}", n + 1),
            family: Family::Arbitrageur,
            kind: "Relations",
            book: names.join(", "),
            params,
        });
    }
    let traders = usize::try_from(noise).unwrap_or(usize::MAX);
    for (n, s) in t.noise.iter().take(traders).enumerate() {
        all.push(Actor {
            entry: None,
            id: nth(NOISE_FIRST, n),
            name: format!("retail-{}", n + 1),
            family: Family::Retail,
            kind: "Retail",
            book: weights_name(&s.weights),
            params: vec![
                time("One order every", s.mean_gap),
                param("Smallest order", s.min_lots, "lots"),
                param("Largest order", s.max_lots, "lots"),
                per_mille("Buys", s.buy_per_mille),
                param("Weight of spot", s.weights.spot, ""),
                param("Weight of the perpetual", s.weights.perpetual, ""),
                param("Weight of each future", s.weights.future, ""),
                param("Weight of each option", s.weights.option, ""),
            ],
        });
    }
    for (n, s) in t.signal.iter().enumerate() {
        let (kind, name) = match s.signal {
            Signal::Momentum => ("Momentum", "momentum"),
            Signal::MeanReversion => ("Mean reversion", "reversion"),
        };
        all.push(Actor {
            entry: None,
            id: nth(SIGNAL_FIRST, n),
            name: format!("{name}-{}", n + 1),
            family: Family::Taker,
            kind,
            book: instrument_name(s.instrument),
            params: vec![
                param("Lookback", s.lookback, "samples"),
                param("Threshold", s.threshold_bps, "bps"),
                time("Cooldown", s.cooldown),
                param("Smallest order", s.min_lots.0, "lots"),
                param("Largest order", s.max_lots.0, "lots"),
                param("Largest position", s.max_position, "lots"),
            ],
        });
    }
    for (n, l) in t.limit.iter().enumerate() {
        all.push(Actor {
            entry: None,
            id: nth(LIMIT_FIRST, n),
            name: format!("limit-{}", n + 1),
            family: Family::Taker,
            kind: "Limit orders",
            book: instrument_name(l.instrument),
            params: vec![
                time("One order every", l.mean_gap),
                param("Smallest order", l.min_lots.0, "lots"),
                param("Largest order", l.max_lots.0, "lots"),
                per_mille("Buys", l.buy_per_mille),
                per_mille("Orders that rest", l.gtc_per_mille),
                param("Improves the price by, at most", l.improve_ticks, "ticks"),
                param("Farthest from the mark", l.band_bps, "bps"),
                time("Rests for", l.timeout),
                param("Orders at once, at most", l.max_outstanding, ""),
                param("Largest position", l.max_position, "lots"),
            ],
        });
    }
    for (n, v) in t.value.iter().enumerate() {
        let c = &v.config;
        all.push(Actor {
            entry: None,
            id: nth(VALUE_FIRST, n),
            name: format!("value-{}", n + 1),
            family: Family::Taker,
            kind: "Value",
            book: instrument_name(c.instrument),
            params: vec![
                time("Looks every", c.mean_gap),
                time("Value seen late by", v.delay),
                param("Error of what it sees", c.noise_bps, "bps"),
                per_mille("Weight of what it sees", c.weight),
                param("Threshold", c.threshold_bps, "bps"),
                param("Closes at", c.exit_bps, "bps"),
                param("Smallest order", c.min_lots.0, "lots"),
                param("Largest order", c.max_lots.0, "lots"),
                param("Largest position", c.max_position, "lots"),
            ],
        });
    }
}
