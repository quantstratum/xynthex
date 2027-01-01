//! What goes between an administrator's change of the actors and the run
//! under way (ADR 0033 sections 4 and 5).
//!
//! The roster ([`crate::roster::RosterStore`]) decides what of a change can
//! be taken now and asks for it here. The host of the agents
//! ([`crate::rfull`]) takes it at its next index step, once a simulated
//! second, and writes back how each actor stands. It is no input of the
//! venue: the tape records what the change causes, orders, cancels and
//! account adjustments, so the run verifies by its replay. A run without a
//! gateway has no such channel.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::json;
use xynthex_agents::limit_taker::LimitConfig;
use xynthex_agents::linear_mm::LinearBook;
use xynthex_agents::signal_taker::SignalConfig;
use xynthex_types::{Decimal, SimDuration, SimTime};

use crate::desks::DeskLayout;
use crate::rfull::MakerLayout;
use crate::takers::{NoiseSpec, ParitySpec, RelationSpec, ValueSpec};

/// The file in a run's directory that says which changes its actors took
/// while it went on. A run with one cannot be run again from its manifest,
/// and the registry refuses it. It is beside the manifest and not in it: the
/// manifest's crate is part of the core fingerprint, and another one would
/// leave the runs of the build before it without a verifier.
pub const CHANGES_FILE: &str = "changes.json";

/// How often a position being closed sends an order.
pub const CLOSE_EVERY: SimDuration = SimDuration(12_000_000_000);
/// The orders a position is closed in, when the books show enough.
pub const CLOSE_PARTS: u64 = 10;
/// The orders a second that close positions when the actors that run leave
/// less of the limit: a close always goes on, and the limit, an estimate from
/// above, is passed by this at most.
pub const LEAST_CLOSING: u64 = 100;

/// One agent with its parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActorSpec {
    /// A maker of one linear book.
    Maker(LinearBook, MakerLayout),
    /// A maker of several books, or of the options.
    Desk(DeskLayout),
    /// A retail trader.
    Noise(NoiseSpec),
    /// A momentum or mean reverting taker.
    Signal(SignalConfig),
    /// A limit order taker.
    Limit(LimitConfig),
    /// A value agent.
    Value(ValueSpec),
    /// A parity arbitrageur.
    Parity(ParitySpec),
    /// A relation arbitrageur.
    Relation(RelationSpec),
}

/// What is asked of an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// To run with these parameters, from now on: one that runs starts
    /// again on its account, with its position.
    Run(Box<ActorSpec>),
    /// To cancel its orders, close its position little by little and be
    /// off.
    Stop,
    /// One that is closing: to close the rest at once.
    CloseNow,
}

/// One change asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The agent, of the same number as its account.
    pub agent: u32,
    /// Its entry in the roster.
    pub entry: String,
    /// Which ask of the run it is part of: a refusal names it.
    pub number: u64,
    /// What is asked.
    pub ask: Ask,
}

/// How an agent that a change touched stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// It runs as it was asked to.
    Running,
    /// It is off: no order and no position.
    Off,
    /// Its orders are being cancelled, before it starts again or closes.
    Changing,
    /// It closes its position.
    Closing,
}

impl Stage {
    /// Its name on the wire.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Off => "off",
            Self::Changing => "changing",
            Self::Closing => "closing",
        }
    }
}

/// [`Stage`] and, for one that closes, the XYZ left of those it had, every
/// contract by its size whatever its side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing {
    /// Where it is.
    pub stage: Stage,
    /// The XYZ still open.
    pub left: Decimal,
    /// The XYZ open when it began to close.
    pub of: Decimal,
    /// Whether the rest is being closed at once.
    pub at_once: bool,
}

/// A change the run took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    /// The simulated instant.
    pub t: SimTime,
    /// The entry of the actor.
    pub entry: String,
    /// `run`, `stop` or `closeNow`.
    pub what: &'static str,
}

#[derive(Debug, Default)]
struct Inner {
    asked: Vec<Change>,
    standing: BTreeMap<u32, Standing>,
    /// The arbitrageurs that would lose track of something if they started
    /// again.
    holding: BTreeSet<u32>,
    /// The asks the run did not take, until the roster reads them.
    refused: BTreeSet<u64>,
    taken: Vec<Taken>,
    /// The orders a second the actors that run leave free.
    room: u64,
    over: bool,
}

/// The changes asked for and how they stand, shared by the roster and the
/// run.
#[derive(Debug, Default)]
pub struct LiveActors(Mutex<Inner>);

impl LiveActors {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks for `changes`, together; false when the run is over.
    #[must_use]
    pub fn ask(&self, changes: Vec<Change>) -> bool {
        let mut inner = self.lock();
        if inner.over {
            return false;
        }
        for c in &changes {
            // Until the run takes it, the panel already says so.
            if matches!(c.ask, Ask::Run(_) | Ask::Stop) {
                let now = Standing {
                    stage: Stage::Changing,
                    left: Decimal::ZERO,
                    of: Decimal::ZERO,
                    at_once: false,
                };
                inner.standing.insert(c.agent, now);
            } else if let Some(s) = inner.standing.get_mut(&c.agent) {
                s.at_once = true;
            }
        }
        inner.asked.extend(changes);
        true
    }

    /// The run takes what was asked, oldest first, but what `fits` refuses:
    /// that changes nothing, and the roster hears of it.
    pub(crate) fn take(&self, t: SimTime, fits: impl Fn(&Change) -> bool) -> Vec<Change> {
        let mut inner = self.lock();
        let (asked, refused): (Vec<_>, Vec<_>) =
            std::mem::take(&mut inner.asked).into_iter().partition(fits);
        for c in refused {
            // How it stood is published again with the rest.
            inner.standing.remove(&c.agent);
            inner.refused.insert(c.number);
        }
        for c in &asked {
            let taken = Taken {
                t,
                entry: c.entry.clone(),
                what: match c.ask {
                    Ask::Run(_) => "run",
                    Ask::Stop => "stop",
                    Ask::CloseNow => "closeNow",
                },
            };
            // A maker of the futures is five agents and one change.
            if !inner.taken.contains(&taken) {
                inner.taken.push(taken);
            }
        }
        asked
    }

    /// The asks the run did not take since the last call.
    pub(crate) fn refused(&self) -> BTreeSet<u64> {
        std::mem::take(&mut self.lock().refused)
    }

    /// Whether `agent` is an arbitrageur that would lose track of something
    /// if it started again, as of the last simulated second.
    pub(crate) fn is_holding(&self, agent: u32) -> bool {
        self.lock().holding.contains(&agent)
    }

    /// How the agents of the changes taken so far stand, and the
    /// arbitrageurs that hold something.
    pub(crate) fn publish(
        &self,
        standing: impl IntoIterator<Item = (u32, Standing)>,
        holding: BTreeSet<u32>,
    ) {
        let mut inner = self.lock();
        inner.holding = holding;
        for (agent, s) in standing {
            // One asked for meanwhile is not taken yet: its own word stands.
            if !inner.asked.iter().any(|c| c.agent == agent) {
                inner.standing.insert(agent, s);
            }
        }
    }

    /// The actors that run leave `orders` a second of the limit free.
    pub(crate) fn set_room(&self, orders: u64) {
        self.lock().room = orders;
    }

    /// The most orders that close positions in a second.
    #[must_use]
    pub fn room(&self) -> u64 {
        self.lock().room.max(LEAST_CLOSING)
    }

    /// The run is over: it takes no more changes.
    pub(crate) fn end(&self) {
        self.lock().over = true;
    }

    /// Whether the run is over.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.lock().over
    }

    /// How `agent` stands; `None` for one no change touched.
    #[must_use]
    pub fn standing(&self, agent: u32) -> Option<Standing> {
        self.lock().standing.get(&agent).copied()
    }

    /// The changes the run took, in order.
    #[must_use]
    pub fn taken(&self) -> Vec<Taken> {
        self.lock().taken.clone()
    }

    /// Writes [`CHANGES_FILE`] in the run directory `dir` of run `run_id`, if
    /// it took any change.
    ///
    /// # Errors
    ///
    /// The file's.
    pub fn mark(&self, dir: &Path, run_id: &str) -> std::io::Result<()> {
        let taken = self.taken();
        if taken.is_empty() {
            return Ok(());
        }
        let rows: Vec<_> = taken
            .iter()
            .map(|c| json!({ "t": c.t.0.to_string(), "actor": c.entry, "change": c.what }))
            .collect();
        let text = json!({ "runId": run_id, "changes": rows }).to_string() + "\n";
        let mut f = std::fs::File::create(dir.join(CHANGES_FILE))?;
        std::io::Write::write_all(&mut f, text.as_bytes())?;
        f.sync_all()
    }
}
