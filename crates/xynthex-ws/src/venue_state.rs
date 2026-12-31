//! The state of the venue an operator sees (ADR 0033 section 6): the actors
//! of the run and what each account has, once a second.
//!
//! The run writes it aside, as it counts the arbitrage packages
//! ([`crate::status::Packages`]): nothing in the run reads it back, so no
//! record and no hash depends on it.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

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

/// One position of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PositionLine {
    /// The instrument.
    pub symbol: String,
    /// Signed XYZ.
    pub quantity: Published,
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
    /// The equity since the account's first view of the run, without its
    /// deposits.
    pub change: Published,
    /// `change` without what the index did to the XYZ the account held at
    /// that first view: what it won or lost by trading. Each actor starts
    /// with so much XYZ that its price hides everything else.
    pub trading: Published,
    /// `healthy`, `reduceOnly` or `default`.
    pub state: &'static str,
    /// Its orders in the books now.
    pub open_orders: Digits,
    /// Its orders accepted in the run.
    pub orders: Digits,
    /// Its orders rejected in the run.
    pub rejected: Digits,
    /// XYZ traded in the run.
    pub volume: Published,
    /// Its open sessions; none for an actor.
    pub sessions: u32,
    /// How many derivatives it has a position in.
    pub positions: usize,
    /// The sum of those positions in XYZ, signed.
    pub net: Published,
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
    /// Liquidations started in the run.
    pub liquidations: u64,
    /// The books, by kind.
    pub books: Vec<BooksLine>,
    /// Every account, by number.
    pub accounts: Vec<AccountLine>,
}

/// Where the run writes its state and the edge reads it.
#[derive(Debug, Default)]
pub struct VenueState {
    actors: OnceLock<Vec<Actor>>,
    now: Mutex<Option<Arc<VenueNow>>>,
}

impl VenueState {
    /// The state of a run with these actors, before its first second.
    #[must_use]
    pub fn new(actors: Vec<Actor>) -> Self {
        let this = Self::default();
        let _ = this.actors.set(actors);
        this
    }

    /// The run's actors.
    #[must_use]
    pub fn actors(&self) -> &[Actor] {
        self.actors.get().map_or(&[], Vec::as_slice)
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
