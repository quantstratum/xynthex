//! What an operator sees of a run (ADR 0033 section 6): the actors as
//! configured ([`actors`]) and, once a simulated second, what every account
//! has ([`Board`]).
//!
//! The board reads the venue's outputs as the host routes them and writes
//! to a [`VenueState`] that nothing in the run reads, so a run's records and
//! hashes are the same with it and without.

use std::collections::BTreeMap;
use std::sync::Arc;

use xynthex_agents::desk_mm::HedgeBook;
use xynthex_agents::linear_mm::LinearBook;
use xynthex_agents::relation_arb::Relation;
use xynthex_agents::signal_taker::Signal;
use xynthex_core::ledger::collateral::{AccountState, CollateralView};
use xynthex_core::liquidation::LiquidationRecord;
use xynthex_core::orders::{Owner, Side};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::feed::LatencyModel;
use xynthex_types::{
    AccountId, Decimal, InstrumentId, InstrumentKind, OrderId, SessionId, SimDuration, SimTime,
};
use xynthex_ws::venue_state::{
    AccountLine, Actor, BooksLine, Family, Param, PositionLine, VenueNow, VenueState,
};
use xynthex_ws::wire::{Digits, Published};

use crate::desks::DeskLayout;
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

// ----- the accounts, live -----

#[derive(Debug, Default)]
struct Line {
    view: Option<CollateralView>,
    /// The equity its change is counted from.
    from: Option<i128>,
    /// The XYZ (base quanta) and the index at the first view.
    held: (i128, Decimal),
    /// A deposit or a withdrawal was applied: the next view moves `from`
    /// by it, so the change does not count it.
    adjusted: bool,
    open_orders: u64,
    orders: u64,
    rejected: u64,
    volume: Decimal,
    sessions: u32,
    positions: BTreeMap<InstrumentId, i64>,
}

impl Line {
    fn see(&mut self, view: CollateralView, index: Decimal) {
        if self.view.is_none() {
            self.held = (view.xyz, index);
        }
        let before = self.view.map_or(view.equity, |v| v.equity);
        let from = *self.from.get_or_insert(view.equity);
        if std::mem::take(&mut self.adjusted) {
            // The change stays as it was at the last view.
            self.from = Some(from.saturating_add(view.equity.saturating_sub(before)));
        }
        self.view = Some(view);
    }
}

#[derive(Debug)]
struct Book {
    symbol: String,
    kind: InstrumentKind,
    /// XYZ of one lot.
    lot: Decimal,
}

#[derive(Debug, Default, Clone, Copy)]
struct Flow {
    open_orders: u64,
    orders: u64,
    trades: u64,
    volume: Decimal,
}

/// The run's accounts and books as its outputs leave them.
#[derive(Debug)]
pub struct Board {
    out: Arc<VenueState>,
    lines: BTreeMap<AccountId, Line>,
    books: BTreeMap<InstrumentId, Book>,
    flows: [Flow; KINDS.len()],
    orders: BTreeMap<OrderId, (AccountId, usize)>,
    sessions: BTreeMap<SessionId, AccountId>,
    /// XYZ of one base quantum: the spot lot.
    base: Decimal,
    index: Decimal,
    liquidations: u64,
    next: SimTime,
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
            base: Decimal::ONE,
            index: Decimal::ZERO,
            liquidations: 0,
            next: SimTime(0),
        }
    }

    fn account_of(&self, owner: Owner) -> Option<AccountId> {
        match owner {
            // Each agent trades for the account of the same number.
            Owner::Agent(a) => Some(AccountId(a.0)),
            Owner::Session(s) => self.sessions.get(&s).copied(),
            Owner::Liquidation => None,
        }
    }

    fn traded(&mut self, account: AccountId, instrument: InstrumentId, side: Side, lots: u64) {
        let Some(book) = self.books.get(&instrument) else {
            return;
        };
        let line = self.lines.entry(account).or_default();
        line.volume = line.volume.saturating_add(xyz(i128::from(lots), book.lot));
        // Spot moves the XYZ balance: it leaves no position.
        if book.kind == InstrumentKind::Spot {
            return;
        }
        let lots = i64::try_from(lots).unwrap_or(i64::MAX);
        let q = line.positions.entry(instrument).or_default();
        *q = match side {
            Side::Buy => q.saturating_add(lots),
            Side::Sell => q.saturating_sub(lots),
        };
        if *q == 0 {
            line.positions.remove(&instrument);
        }
    }

    fn core(&mut self, output: &CoreOutput) {
        match output {
            CoreOutput::Accepted {
                order,
                owner,
                instrument,
                ..
            } => {
                let kind = self.books.get(instrument).map(|b| kind_at(b.kind));
                if let (Some(account), Some(kind)) = (self.account_of(*owner), kind) {
                    self.orders.insert(*order, (account, kind));
                    let line = self.lines.entry(account).or_default();
                    line.orders += 1;
                    line.open_orders += 1;
                    self.flows[kind].orders += 1;
                    self.flows[kind].open_orders += 1;
                }
            }
            CoreOutput::Rejected { owner, .. } => {
                if let Some(account) = self.account_of(*owner) {
                    self.lines.entry(account).or_default().rejected += 1;
                }
            }
            CoreOutput::Done { order, .. } => {
                if let Some((account, kind)) = self.orders.remove(order) {
                    let line = self.lines.entry(account).or_default();
                    line.open_orders = line.open_orders.saturating_sub(1);
                    let flow = &mut self.flows[kind];
                    flow.open_orders = flow.open_orders.saturating_sub(1);
                }
            }
            CoreOutput::Fill(f) => self.traded(f.account, f.instrument, f.side, f.qty.0),
            CoreOutput::Trade(t) => {
                if let Some(book) = self.books.get(&t.instrument) {
                    let flow = &mut self.flows[kind_at(book.kind)];
                    flow.trades += 1;
                    flow.volume = flow
                        .volume
                        .saturating_add(xyz(i128::from(t.qty.0), book.lot));
                }
            }
            CoreOutput::AdlClose(a) => self.set_position(a.account, a.instrument, a.position),
            _ => {}
        }
    }

    fn set_position(&mut self, account: AccountId, instrument: InstrumentId, lots: i64) {
        let positions = &mut self.lines.entry(account).or_default().positions;
        if lots == 0 {
            positions.remove(&instrument);
        } else {
            positions.insert(instrument, lots);
        }
    }

    /// Reads the outputs of one input, and writes the state when its second
    /// is over: at the collateral step, whose views are all of one instant.
    pub fn observe(&mut self, t: SimTime, outputs: &[Out]) {
        let mut views = false;
        for o in outputs {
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
                    self.books.insert(s.id, Book { symbol, kind, lot });
                }
                VenueOutput::Expiry(e) => {
                    for s in &e.settlements {
                        self.books.remove(&s.instrument);
                        for line in self.lines.values_mut() {
                            line.positions.remove(&s.instrument);
                        }
                    }
                }
                VenueOutput::Carried(c) => {
                    let spot = self
                        .books
                        .get(&c.instrument)
                        .is_none_or(|b| b.kind == InstrumentKind::Spot);
                    if !spot {
                        self.set_position(c.account, c.instrument, c.q);
                    }
                }
                VenueOutput::AccountAdjusted(a) => {
                    self.lines.entry(a.account).or_default().adjusted = true;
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
                VenueOutput::Liquidation(LiquidationRecord::Started(_)) => self.liquidations += 1,
                _ => {}
            }
        }
        if views && t >= self.next {
            self.next = SimTime(t.0.saturating_add(PUBLISH_EVERY.0));
            self.out.set(self.now(t));
        }
    }

    /// The state as of `t`: every account a collateral step has seen.
    #[must_use]
    pub fn now(&self, t: SimTime) -> VenueNow {
        let mut interest = [Decimal::ZERO; KINDS.len()];
        let mut instruments = [0_usize; KINDS.len()];
        for book in self.books.values() {
            instruments[kind_at(book.kind)] += 1;
        }
        let accounts = self
            .lines
            .iter()
            .filter_map(|(account, line)| {
                let view = line.view?;
                let from = line.from.unwrap_or(view.equity);
                let change = cash(view.equity.saturating_sub(from));
                let (held, index) = line.held;
                let moved = xyz(held, self.base).saturating_mul(self.index.saturating_sub(index));
                let mut net = Decimal::ZERO;
                let mut lines = Vec::new();
                for (id, lots) in &line.positions {
                    let Some(book) = self.books.get(id) else {
                        continue;
                    };
                    let quantity = xyz(i128::from(*lots), book.lot);
                    net = net.saturating_add(quantity);
                    // Every long has its short: one side is the interest.
                    if *lots > 0 {
                        let open = &mut interest[kind_at(book.kind)];
                        *open = open.saturating_add(quantity);
                    }
                    lines.push(PositionLine {
                        symbol: book.symbol.clone(),
                        quantity: quantity.normalize().into(),
                    });
                }
                Some(AccountLine {
                    id: account.0,
                    cash: usdc(cash(view.cash_usdc)),
                    base: xyz(view.xyz, self.base).normalize().into(),
                    equity: usdc(cash(view.equity)),
                    change: usdc(change),
                    trading: usdc(change.saturating_sub(moved)),
                    state: match view.state {
                        AccountState::Healthy => "healthy",
                        AccountState::ReduceOnly => "reduceOnly",
                        AccountState::Default => "default",
                    },
                    open_orders: Digits(line.open_orders),
                    orders: Digits(line.orders),
                    rejected: Digits(line.rejected),
                    volume: line.volume.normalize().into(),
                    sessions: line.sessions,
                    positions: lines.len(),
                    net: net.normalize().into(),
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
            liquidations: self.liquidations,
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
    let rank = match book {
        LinearBook::Future { rank } => format!("{}-", rank + 1),
        _ => String::new(),
    };
    format!("mm-{}-{rank}{}", short(book), n + 1)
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
    for (n, (id, d)) in crate::desks::desk_ids(cfg).zip(&cfg.desks).enumerate() {
        all.push(desk(id, n, d));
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
                param("Least edge", params.arb_tau.normalize(), "USDC"),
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

fn desk(id: u32, n: usize, d: &DeskLayout) -> Actor {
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
        name: format!("mm-desk-{}", n + 1),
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
            param("Least edge", p.tau.normalize(), "USDC"),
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
            param("Least edge", r.tau.normalize(), "USDC"),
            param("Package", r.package.normalize(), "XYZ"),
            time("Deadline", r.deadline),
            param("Slippage", r.slippage, "ticks"),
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
            kind: "Random",
            book: weights_name(&s.weights),
            params: vec![
                time("One order every", s.mean_gap),
                param("Smallest order", s.min_lots, "lots"),
                param("Largest order", s.max_lots, "lots"),
                param(
                    "Buys",
                    Decimal::new(i64::from(s.buy_per_mille), 1).normalize(),
                    "%",
                ),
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
                param(
                    "Buys",
                    Decimal::new(i64::from(l.buy_per_mille), 1).normalize(),
                    "%",
                ),
                param(
                    "Orders that rest",
                    Decimal::new(i64::from(l.gtc_per_mille), 1).normalize(),
                    "%",
                ),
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
                param("Threshold", c.threshold_bps, "bps"),
                param("Closes at", c.exit_bps, "bps"),
                param("Smallest order", c.min_lots.0, "lots"),
                param("Largest order", c.max_lots.0, "lots"),
                param("Largest position", c.max_position, "lots"),
            ],
        });
    }
}
