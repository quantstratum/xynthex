//! Latency models, execution report routing and market data feeds
//! (XM2-15b, CORE 5.3, 5.5, 6.2).
//!
//! - Inbound and outbound latency are per agent, on the `LAT_IN` and
//!   `LAT_OUT` streams keyed by the agent. Market data latency belongs to a
//!   feed, on its `LAT_MD` stream. So latency draws never consume an
//!   agent's strategy stream or another agent's latency stream (CORE 9
//!   item 7).
//! - A [`Feed`] has two states. Its source follows the core outputs at once
//!   and drives conflation; its replica, what `view()` shows, changes only
//!   when a delivery is applied with [`Feed::deliver`] at its class 4
//!   instant. Each batch yields at most one delivery at `t + latency`, one
//!   draw per delivered batch, never before the previous one: the feed is
//!   first in, first out, so a later batch never overtakes an earlier one.
//!   Every agent on the feed gets the identical sequence.
//! - [`ReportRouter`] sends each execution report to the agent that owns the
//!   order, at `t + outbound latency`.

use std::collections::{BTreeMap, BTreeSet};
use xynthex_core::orders::{Owner, Side};
use xynthex_core::outputs::{CoreOutput, LevelDelta};
use xynthex_kernels::latency::exponential_ns;
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_types::{AccountId, AgentId, InstrumentId, Lots, OrderId, SimDuration, SimTime, Ticks};

/// Why a delivery cannot be scheduled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FeedError {
    /// A latency draw or `t + latency` does not fit.
    #[error("a latency does not fit the clock")]
    Overflow,
    /// A conflation interval of zero.
    #[error("a conflation interval must be positive")]
    InvalidInterval,
}

/// A latency model (CORE 5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatencyModel {
    /// The same latency every time.
    Fixed(SimDuration),
    /// `floor` plus an exponential draw with mean `mean` on the model's
    /// stream.
    Exponential {
        /// Least latency.
        floor: SimDuration,
        /// Mean of the random part.
        mean: SimDuration,
    },
}

/// A latency model with its stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latency {
    model: LatencyModel,
    stream: Stream,
}

impl Latency {
    /// The model on the stream `(domain, owner, 0)` of `run_seed`.
    #[must_use]
    pub fn new(model: LatencyModel, run_seed: u64, domain: Domain, owner: u32) -> Self {
        Self {
            model,
            stream: Stream::new(run_seed, StreamKey::new(domain, owner, 0)),
        }
    }

    /// One draw. A fixed model reads no stream.
    ///
    /// # Errors
    ///
    /// [`FeedError::Overflow`].
    pub fn draw(&mut self) -> Result<SimDuration, FeedError> {
        match self.model {
            LatencyModel::Fixed(d) => Ok(d),
            LatencyModel::Exponential { floor, mean } => exponential_ns(&mut self.stream, mean.0)
                .and_then(|ns| floor.0.checked_add(ns))
                .map(SimDuration)
                .ok_or(FeedError::Overflow),
        }
    }

    /// `t + draw`.
    ///
    /// # Errors
    ///
    /// [`FeedError::Overflow`].
    pub fn after(&mut self, t: SimTime) -> Result<SimTime, FeedError> {
        let d = self.draw()?;
        t.checked_add(d).map_err(|_| FeedError::Overflow)
    }
}

/// How a feed conflates (CORE 5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conflation {
    /// Every L2 delta.
    EveryDelta,
    /// The top of book of the changed instruments, at most once per
    /// `interval`; changes in between wait for the next batch after it.
    TopOfBook {
        /// The interval.
        interval: SimDuration,
    },
}

/// The top of one book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Top {
    /// The instrument.
    pub instrument: InstrumentId,
    /// Best bid and its quantity.
    pub bid: Option<(Ticks, Lots)>,
    /// Best ask and its quantity.
    pub ask: Option<(Ticks, Lots)>,
}

/// What a feed delivers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedMessage {
    /// The deltas of one batch, in output order.
    Deltas(Vec<LevelDelta>),
    /// The tops of the instruments changed since the last message, by id.
    Tops(Vec<Top>),
}

/// A market data feed and its replica (CORE 5.3, 5.5).
#[derive(Debug, Clone)]
pub struct Feed {
    instruments: BTreeSet<InstrumentId>,
    conflation: Conflation,
    latency: Latency,
    /// The books as the core left them, for conflation and [`Feed::fork`].
    source: BTreeMap<(InstrumentId, Side, Ticks), Lots>,
    /// The books as delivered.
    levels: BTreeMap<(InstrumentId, Side, Ticks), Lots>,
    /// The instant of the last delivery scheduled.
    last_delivery: Option<SimTime>,
    dirty: BTreeSet<InstrumentId>,
    next_top: Option<SimTime>,
    /// False when nothing reads the source ([`Feed::without_source`]).
    keeps_source: bool,
}

impl Feed {
    /// Feed `id` of `instruments`, its latency on `LAT_MD`.
    ///
    /// # Errors
    ///
    /// [`FeedError::InvalidInterval`].
    pub fn new(
        id: u32,
        instruments: impl IntoIterator<Item = InstrumentId>,
        conflation: Conflation,
        latency: LatencyModel,
        run_seed: u64,
    ) -> Result<Self, FeedError> {
        if let Conflation::TopOfBook { interval } = conflation
            && interval.0 == 0
        {
            return Err(FeedError::InvalidInterval);
        }
        Ok(Self {
            instruments: instruments.into_iter().collect(),
            conflation,
            latency: Latency::new(latency, run_seed, Domain::LAT_MD, id),
            source: BTreeMap::new(),
            levels: BTreeMap::new(),
            last_delivery: None,
            dirty: BTreeSet::new(),
            next_top: None,
            keeps_source: true,
        })
    }

    /// Keeps no books as the core left them, only as delivered: what it
    /// delivers, and when, is the same. For a feed of every delta that is
    /// never forked; any other feed reads them, and stays as it is.
    #[must_use]
    pub fn without_source(mut self) -> Self {
        if self.conflation == Conflation::EveryDelta {
            self.keeps_source = false;
            self.source.clear();
        }
        self
    }

    /// A feed `id` of `instruments` that starts now from the books this one
    /// follows, as the core left them (ADR 0033: an actor added while the
    /// run goes on). From here on it delivers as [`Feed::new`] does, every
    /// delta.
    #[must_use]
    pub fn fork(
        &self,
        id: u32,
        instruments: impl IntoIterator<Item = InstrumentId>,
        latency: LatencyModel,
        run_seed: u64,
    ) -> Self {
        debug_assert!(self.keeps_source, "a fork of a feed without its source");
        let instruments: BTreeSet<InstrumentId> = instruments.into_iter().collect();
        let source: BTreeMap<_, _> = self
            .source
            .iter()
            .filter(|((i, _, _), _)| instruments.contains(i))
            .map(|(level, lots)| (*level, *lots))
            .collect();
        Self {
            instruments,
            conflation: Conflation::EveryDelta,
            latency: Latency::new(latency, run_seed, Domain::LAT_MD, id),
            levels: source.clone(),
            source,
            last_delivery: None,
            dirty: BTreeSet::new(),
            next_top: None,
            keeps_source: true,
        }
    }

    /// Delivers at `latency` from now on, drawn on feed `id` of `run_seed`.
    /// What is on its way arrives first.
    pub fn set_latency(&mut self, id: u32, latency: LatencyModel, run_seed: u64) {
        self.latency = Latency::new(latency, run_seed, Domain::LAT_MD, id);
    }

    fn top_of(
        levels: &BTreeMap<(InstrumentId, Side, Ticks), Lots>,
        instrument: InstrumentId,
    ) -> Top {
        let side = |s: Side| {
            levels
                .range((instrument, s, Ticks(0))..=(instrument, s, Ticks(u128::MAX)))
                .map(|((_, _, p), q)| (*p, *q))
        };
        Top {
            instrument,
            bid: side(Side::Buy).next_back(),
            ask: side(Side::Sell).next(),
        }
    }

    /// Takes the books of `other`, as delivered.
    pub fn take_books(&mut self, other: &Self) {
        self.levels.clone_from(&other.levels);
    }

    /// Applies a delivery to the replica, at its class 4 instant.
    pub fn deliver(&mut self, message: &FeedMessage) {
        match message {
            FeedMessage::Deltas(deltas) => {
                for delta in deltas {
                    let key = (delta.instrument, delta.side, delta.price);
                    if delta.qty.0 == 0 {
                        self.levels.remove(&key);
                    } else {
                        self.levels.insert(key, delta.qty);
                    }
                }
            }
            FeedMessage::Tops(tops) => {
                for top in tops {
                    let id = top.instrument;
                    self.levels.retain(|(i, _, _), _| *i != id);
                    for (side, level) in [(Side::Buy, top.bid), (Side::Sell, top.ask)] {
                        if let Some((price, qty)) = level {
                            self.levels.insert((id, side, price), qty);
                        }
                    }
                }
            }
        }
    }

    /// The replica's quantity at a level.
    #[must_use]
    pub fn level(&self, instrument: InstrumentId, side: Side, price: Ticks) -> Lots {
        self.levels
            .get(&(instrument, side, price))
            .copied()
            .unwrap_or(Lots(0))
    }

    /// True when the feed follows `instrument`: a level of it in an
    /// input's outputs makes, with [`Conflation::EveryDelta`], a delivery.
    #[must_use]
    pub fn follows(&self, instrument: InstrumentId) -> bool {
        self.instruments.contains(&instrument)
    }

    /// Follows `instrument` from now on: its levels in later outputs are
    /// delivered (an instrument listed after the feed was built).
    pub fn follow(&mut self, instrument: InstrumentId) {
        self.instruments.insert(instrument);
    }

    /// Stops following `instrument` (its delisting): later outputs of it are
    /// not delivered, and its source levels are dropped. Levels already
    /// delivered stay in the replica until a delivered delta clears them.
    pub fn unfollow(&mut self, instrument: InstrumentId) {
        self.instruments.remove(&instrument);
        self.source.retain(|(i, _, _), _| *i != instrument);
        self.dirty.remove(&instrument);
    }

    /// The replica's levels of `(instrument, side)`, best first.
    #[must_use]
    pub fn levels(&self, instrument: InstrumentId, side: Side) -> Vec<(Ticks, Lots)> {
        let it = self
            .levels
            .range((instrument, side, Ticks(0))..=(instrument, side, Ticks(u128::MAX)))
            .map(|((_, _, p), q)| (*p, *q));
        match side {
            Side::Buy => it.rev().collect(),
            Side::Sell => it.collect(),
        }
    }

    /// The replica's top of `instrument`.
    #[must_use]
    pub fn top(&self, instrument: InstrumentId) -> Top {
        Self::top_of(&self.levels, instrument)
    }

    /// Follows the outputs of one input at `t` in the source, and returns
    /// the delivery, if any, at `max(t + latency, previous delivery)`. The
    /// replica does not change until [`Feed::deliver`].
    ///
    /// # Errors
    ///
    /// [`FeedError::Overflow`].
    pub fn on_outputs(
        &mut self,
        t: SimTime,
        outputs: &[CoreOutput],
    ) -> Result<Option<(SimTime, FeedMessage)>, FeedError> {
        let mut deltas = Vec::new();
        for output in outputs {
            if let CoreOutput::Level(delta) = output
                && self.instruments.contains(&delta.instrument)
            {
                if self.keeps_source {
                    let key = (delta.instrument, delta.side, delta.price);
                    if delta.qty.0 == 0 {
                        self.source.remove(&key);
                    } else {
                        self.source.insert(key, delta.qty);
                    }
                    self.dirty.insert(delta.instrument);
                }
                deltas.push(*delta);
            }
        }
        let message = match self.conflation {
            Conflation::EveryDelta => {
                self.dirty.clear();
                (!deltas.is_empty()).then_some(FeedMessage::Deltas(deltas))
            }
            Conflation::TopOfBook { interval } => {
                let due = self.next_top.is_none_or(|next| t >= next);
                if self.dirty.is_empty() || !due {
                    None
                } else {
                    let tops = std::mem::take(&mut self.dirty)
                        .into_iter()
                        .map(|id| Self::top_of(&self.source, id))
                        .collect();
                    self.next_top = Some(t.checked_add(interval).map_err(|_| FeedError::Overflow)?);
                    Some(FeedMessage::Tops(tops))
                }
            }
        };
        let Some(message) = message else {
            return Ok(None);
        };
        Ok(Some((self.schedule(t)?, message)))
    }

    /// The instant a message of `t` arrives: `max(t + latency, previous
    /// delivery)`. [`Feed::on_outputs`] calls it for the messages it makes; a
    /// caller that shares one message among several feeds, for each.
    ///
    /// # Errors
    ///
    /// [`FeedError::Overflow`].
    pub fn schedule(&mut self, t: SimTime) -> Result<SimTime, FeedError> {
        let drawn = self.latency.after(t)?;
        let at = self.last_delivery.map_or(drawn, |last| drawn.max(last));
        self.last_delivery = Some(at);
        Ok(at)
    }
}

/// Routes execution reports to the agents that own the orders.
#[derive(Debug, Clone)]
pub struct ReportRouter {
    owners: BTreeMap<OrderId, AgentId>,
    outbound: BTreeMap<AgentId, Latency>,
    /// The agent of each account, for outputs addressed to an account with
    /// no order: the ADL closes of ADR 0014 section 5.
    accounts: BTreeMap<AccountId, AgentId>,
}

impl ReportRouter {
    /// A router with each agent's outbound latency on `LAT_OUT`.
    #[must_use]
    pub fn new(agents: impl IntoIterator<Item = (AgentId, LatencyModel)>, run_seed: u64) -> Self {
        Self {
            owners: BTreeMap::new(),
            outbound: agents
                .into_iter()
                .map(|(agent, model)| {
                    (
                        agent,
                        Latency::new(model, run_seed, Domain::LAT_OUT, agent.get()),
                    )
                })
                .collect(),
            accounts: BTreeMap::new(),
        }
    }

    /// Routes outputs addressed to an account to its agent
    /// ([`CoreOutput::AdlClose`]).
    #[must_use]
    pub fn with_accounts(
        mut self,
        accounts: impl IntoIterator<Item = (AccountId, AgentId)>,
    ) -> Self {
        self.accounts.extend(accounts);
        self
    }

    /// Reports reach `agent` at `latency` from now on, drawn as
    /// [`ReportRouter::new`] draws it in `run_seed`.
    pub fn set_latency(&mut self, agent: AgentId, latency: LatencyModel, run_seed: u64) {
        self.outbound.insert(
            agent,
            Latency::new(latency, run_seed, Domain::LAT_OUT, agent.get()),
        );
    }

    /// The reports of one batch at `t`: `(agent, deliver at, output)`, in
    /// output order. Each agent draws once per batch it receives.
    ///
    /// # Errors
    ///
    /// [`FeedError::Overflow`].
    pub fn on_outputs(
        &mut self,
        t: SimTime,
        outputs: &[CoreOutput],
    ) -> Result<Vec<(AgentId, SimTime, CoreOutput)>, FeedError> {
        let agent_of = |owner: &Owner| match owner {
            Owner::Agent(agent) => Some(*agent),
            _ => None,
        };
        let mut picked = Vec::new();
        for output in outputs {
            let to = match output {
                CoreOutput::Accepted { order, owner, .. } => {
                    let agent = agent_of(owner);
                    if let Some(agent) = agent {
                        self.owners.insert(*order, agent);
                    }
                    agent
                }
                CoreOutput::Rejected { owner, .. }
                | CoreOutput::ReplaceRejected { owner, .. }
                | CoreOutput::CancelRejected { owner, .. }
                | CoreOutput::Replaced { owner, .. } => agent_of(owner),
                CoreOutput::Fill(fill) => self.owners.get(&fill.order).copied(),
                CoreOutput::Done { order, .. } => self.owners.remove(order),
                CoreOutput::AdlClose(a) => self.accounts.get(&a.account).copied(),
                _ => None,
            };
            if let Some(agent) = to {
                picked.push((agent, output.clone()));
            }
        }
        let mut at = BTreeMap::new();
        let mut out = Vec::with_capacity(picked.len());
        for (agent, output) in picked {
            let when = match at.get(&agent) {
                Some(when) => *when,
                None => {
                    let when = match self.outbound.get_mut(&agent) {
                        Some(latency) => latency.after(t)?,
                        None => t,
                    };
                    at.insert(agent, when);
                    when
                }
            };
            out.push((agent, when, output));
        }
        Ok(out)
    }
}
