//! The state of the venue an operator sees (ADR 0033 section 6): the actors
//! of the run and what each account has, once a second.
//!
//! The run writes it aside, as it counts the arbitrage packages
//! ([`crate::status::Packages`]): nothing in the run reads it back, so no
//! record and no hash depends on it.

use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;
use xynthex_types::{Decimal, SimTime};

use crate::wire::{Digits, Published};

/// One parameter of an actor, as the operator reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Param {
    /// What it is.
    pub name: &'static str,
    /// Its value.
    pub value: String,
    /// The value's unit, empty when it has none.
    pub unit: &'static str,
}

/// The families an operator tells the actors apart by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Family {
    /// Rests quotes on both sides of its books.
    MarketMaker,
    /// Trades one relation between instruments.
    Arbitrageur,
    /// Sends orders at random.
    Retail,
    /// Every other taker: momentum, mean reversion, limit orders, value.
    Taker,
}

/// One actor of the run and how it is configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Actor {
    /// Its account, of the same number as the agent.
    pub id: u32,
    /// Its name, the same in every run of the same population.
    pub name: String,
    /// Its family.
    pub family: Family,
    /// What it does within its family.
    pub kind: &'static str,
    /// The books it works on.
    pub book: String,
    /// Its entry in the roster of actors; none for one that every run has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// Its parameters.
    pub params: Vec<Param>,
}

/// One position of an account; of a derivative of an account in hedge mode,
/// one of its legs (ADR 0028).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionLine {
    /// The instrument.
    pub symbol: String,
    /// `long` or `short` for a leg; `null` for a net position.
    pub side: Option<&'static str>,
    /// Signed XYZ.
    pub quantity: Published,
    /// Its average entry price, as `GET /api/v1/positions` gives it.
    pub entry_price: Option<Published>,
    /// Its unrealised `PnL` in USDC at the last mark; `null` with no mark.
    pub upnl: Option<Published>,
}

/// The liquidations of an account in the run: one may be over before the
/// next second, so its state alone does not tell of it (QA P61).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiquidationLine {
    /// How many, each once however many passes it took.
    pub count: u32,
    /// When the last one began, UNIX seconds of the wall clock.
    pub at: u64,
    /// How the last one ended, as the account's own stream names it;
    /// `null` while the venue works on it.
    pub outcome: Option<&'static str>,
}

/// How far a quote is from the middle of its book, beside the best one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QuoteLine {
    /// The book.
    pub symbol: String,
    /// Its distance, in basis points of the middle price.
    pub own: Published,
    /// That of the best bid and the best ask: half the spread.
    pub best: Published,
}

/// What an arbitrageur waits for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EdgeLine {
    /// USDC the best package left after its fees at the last look; `null`
    /// when the books could not price any.
    pub best: Option<Published>,
    /// USDC one has to leave more than.
    pub above: Published,
}

/// What one account has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountLine {
    /// The account.
    pub id: u32,
    /// USDC balance.
    pub cash: Published,
    /// XYZ balance.
    pub base: Published,
    /// Its equity in USDC.
    pub equity: Published,
    /// The equity since the account's first view of the run, less what was
    /// deposited since and plus what was withdrawn: the XYZ of each at the
    /// last index published before it.
    pub change: Published,
    /// `change` without what the index did to the XYZ of that first view,
    /// and to the XYZ deposited or withdrawn since, from its own moment on:
    /// what the account won or lost by its orders and by the positions it
    /// started with, funding and fees included. It is 0 for one with
    /// neither. Each actor starts with so much XYZ that its price hides
    /// everything else.
    pub trading: Published,
    /// `healthy`, `reduceOnly` or `default`.
    pub state: &'static str,
    /// Its orders in the books now.
    pub open_orders: Digits,
    /// Its orders accepted in the run.
    pub orders: Digits,
    /// Its orders rejected in the run.
    pub rejected: Digits,
    /// The times it moved an order of its own in the run: a market maker
    /// keeps its orders and changes their price.
    pub requotes: Digits,
    /// Its trades in the run, one for each fill.
    pub trades: Digits,
    /// XYZ traded in the run.
    pub volume: Published,
    /// Its liquidations in the run; `null` without one.
    pub liquidated: Option<LiquidationLine>,
    /// Its open sessions; none for an actor.
    pub sessions: u32,
    /// Whether it is in hedge mode: a long and a short leg in each
    /// derivative (ADR 0028).
    pub hedge: bool,
    /// Its open positions in derivatives, each leg of its own when it is in
    /// hedge mode.
    pub positions: usize,
    /// Their net delta in XYZ, signed: an option counts by its delta at its
    /// last mark, the others by their size. XYZ held is not in it; a market
    /// maker that hedges has it as its agent does, with the spot it traded in
    /// the run.
    pub net: Published,
    /// The hedges it sent in the run; `null` for an account that is of no
    /// market maker that hedges.
    pub hedges: Option<Digits>,
    /// While it has not traded and quotes: its quote nearest to the best one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<QuoteLine>,
    /// While it has not traded and looks for packages: what it waits for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge: Option<EdgeLine>,
    /// The positions, left out of the list of accounts.
    #[serde(skip)]
    pub lines: Vec<PositionLine>,
}

/// The books of one kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BooksLine {
    /// `spot`, `perpetual`, `future` or `option`.
    pub kind: &'static str,
    /// Instruments listed now.
    pub instruments: usize,
    /// Orders in the books now.
    pub open_orders: Digits,
    /// Orders accepted in the run.
    pub orders: Digits,
    /// Trades of the run.
    pub trades: Digits,
    /// XYZ traded in the run.
    pub volume: Published,
    /// Open interest in XYZ; `null` for spot, which has none.
    pub open_interest: Option<Published>,
}

/// The venue at one instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VenueNow {
    /// The simulated instant.
    pub t: SimTime,
    /// The published index.
    pub index: Decimal,
    /// Liquidations started in the run, each once however many passes it
    /// took.
    pub liquidations: u64,
    /// The books, by kind.
    pub books: Vec<BooksLine>,
    /// Every account, by number.
    pub accounts: Vec<AccountLine>,
}

/// Where the run writes its state and the edge reads it.
#[derive(Debug, Default)]
pub struct VenueState {
    actors: Mutex<Arc<Vec<Actor>>>,
    now: Mutex<Option<Arc<VenueNow>>>,
}

impl VenueState {
    /// The state of a run with these actors, before its first second.
    #[must_use]
    pub fn new(actors: Vec<Actor>) -> Self {
        let this = Self::default();
        this.set_actors(actors);
        this
    }

    /// The run's actors: each that runs, and those a change stopped while
    /// it went on, whose accounts stay (ADR 0033).
    #[must_use]
    pub fn actors(&self) -> Arc<Vec<Actor>> {
        Arc::clone(&self.actors.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Replaces the actors, after a change of them while the run goes on.
    pub fn set_actors(&self, actors: Vec<Actor>) {
        *self.actors.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(actors);
    }

    /// Replaces the state.
    pub fn set(&self, now: VenueNow) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(now));
    }

    /// The last state, `None` before the first.
    #[must_use]
    pub fn now(&self) -> Option<Arc<VenueNow>> {
        self.now
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}
