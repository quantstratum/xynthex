//! The host's side of an administrator's changes of the actors of the run
//! under way (ADR 0033 sections 4 and 5; [`crate::live_actors`]).
//!
//! A change is taken at the marks, once a simulated second, and an agent
//! moves one step a second from there: it stops deciding, its open orders
//! are cancelled until the venue has none, and then either an agent with the
//! new parameters starts on the same account with the position it has, or
//! the position is closed by small orders at the best price. What the agent
//! has is read from the board, which follows the venue's outputs.
//!
//! Nothing here can stop a run: an order the venue refuses is sent again at
//! a later step, and a change that makes no sense for its agent leaves it
//! off.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use xynthex_agents::linear_mm::{LinearMarketMaker, LmmEvent};
use xynthex_agents::noise_trader::{NoiseConfig, NoiseTrader};
use xynthex_core::orders::{OrderKind, Side, Tif};
use xynthex_core::outputs::{AdlFill, CoreOutput};
use xynthex_core::venue::AccountAdjust;
use xynthex_driver::agent::{Agent, AgentApi, AgentCommand, AgentSlot};
use xynthex_driver::scheduler::AgentCx;
use xynthex_types::{
    AccountId, AgentId, Decimal, ExecId, InstrumentId, InstrumentKind, Lots, Seq, SimDuration,
    SimTime, Ticks, ValidatedSpec,
};

use super::{
    AGENT_BASE, AGENT_CASH, Arrival, Control, Delivery, MAKER_RETIRE_LEAD, RFullConfig, RFullHooks,
    SEC, Who, constants, endowment_of, linear_maker, live_specs, maker_endowment,
};
use crate::live_actors::{
    ActorSpec, Ask, CLOSE_EVERY, CLOSE_PARTS, Change, LiveActors, Stage, Standing,
};
use crate::takers::{NoiseSpec, Seat};

/// How long an agent that stopped has for what it sent to reach the venue:
/// more than the longest order latency, one second.
const SETTLE: SimDuration = SimDuration(2 * SEC.0);
/// How long an arbitrageur has to end the package under way.
const WIND: SimDuration = SimDuration(10 * SEC.0);
/// How often the rest is sent again when it is closed at once.
const RETRY: SimDuration = SimDuration(2 * SEC.0);
/// The longest a position waits for its next order while its book takes none.
const LONGEST_WAIT: SimDuration = SimDuration(60 * SEC.0);
/// Spot is a balance: nothing to close.
const SPOT: InstrumentId = InstrumentId(0);

type Cx<'a> = AgentCx<'a, Control, Arrival, Delivery>;

/// Where a touched agent is. `then` is what it starts with again; without
/// it the agent closes its position.
enum State {
    Running,
    Off,
    /// An arbitrageur ends its package.
    Winding {
        since: SimTime,
        then: Option<Box<ActorSpec>>,
    },
    /// Its orders are being cancelled.
    Clearing {
        since: SimTime,
        then: Option<Box<ActorSpec>>,
    },
    /// Its endowment is on its way.
    Starting(Box<ActorSpec>),
    Closing {
        of: Decimal,
        series: BTreeMap<InstrumentId, Pace>,
    },
}

/// How the position in one instrument closes.
struct Pace {
    next: SimTime,
    /// The orders still to come of those it is closed in.
    parts: u64,
    /// What was held at the last turn: the same at the next one, it did
    /// nothing.
    held: i64,
    /// The turns in a row that did nothing.
    idle: u32,
}

impl Pace {
    /// It waits from `now` for its next turn: `every`, and twice as long
    /// for each turn in a row that did nothing.
    fn wait(&mut self, now: SimTime, every: SimDuration, q: i64) {
        self.idle = if self.held == q {
            self.idle.saturating_add(1)
        } else {
            0
        };
        self.held = q;
        let times = 1_u64.checked_shl(self.idle).unwrap_or(u64::MAX);
        let wait = every.0.saturating_mul(times).min(LONGEST_WAIT.0);
        self.next = SimTime(now.0.saturating_add(wait));
    }
}

struct Touched {
    state: State,
    /// Cash and base quanta it was given so far.
    granted: (i128, i128),
    at_once: bool,
}

/// The changes of a run.
pub(super) struct Changes {
    shared: Arc<LiveActors>,
    touched: BTreeMap<u32, Touched>,
    /// Endowments to send at the next dispatch.
    grants: Vec<AccountAdjust>,
    /// Agents that receive nothing.
    muted: BTreeSet<AgentId>,
    /// Agents started so far: each draws from streams of its own.
    started: u64,
}

impl Changes {
    pub(super) const fn new(shared: Arc<LiveActors>) -> Self {
        Self {
            shared,
            touched: BTreeMap::new(),
            grants: Vec::new(),
            muted: BTreeSet::new(),
            started: 0,
        }
    }

    pub(super) fn take_grants(&mut self) -> Vec<AccountAdjust> {
        std::mem::take(&mut self.grants)
    }

    pub(super) fn is_muted(&self, agent: AgentId) -> bool {
        self.muted.contains(&agent)
    }
}

/// A position in lots, and the XYZ of a lot.
type Held = (InstrumentId, i64, Decimal);

fn xyz(held: &[Held]) -> Decimal {
    held.iter()
        .map(|(_, q, lot)| Decimal::from(q.unsigned_abs()) * lot)
        .sum()
}

/// What an actor starts a run with, and so what it has at least when it
/// starts while one goes on.
fn endowment(cfg: &RFullConfig, spec: &ActorSpec) -> (i128, i128) {
    let cash = match spec {
        ActorSpec::Maker(book, l) => maker_endowment(cfg, *book, l.limit),
        ActorSpec::Desk(d) => crate::desks::desk_endowment(cfg, d),
        _ => AGENT_CASH,
    };
    (cash, AGENT_BASE)
}

impl RFullHooks {
    /// Whether `agent` is out of the run, or about to be.
    pub(super) fn muted(&self, agent: AgentId) -> bool {
        self.changes.as_ref().is_some_and(|c| c.is_muted(agent))
    }

    /// Takes the changes asked for and moves those under way one step.
    pub(super) fn follow_changes(&mut self, cx: &mut Cx<'_>) {
        let Some(mut ch) = self.changes.take() else {
            return;
        };
        let now = cx.now();
        let changes = ch.shared.take(now, |c| {
            !matches!(c.ask, Ask::Run(_)) || !self.is_holding(&ch, c.agent)
        });
        for change in changes {
            self.take_change(cx, &mut ch, change);
        }
        let ids: Vec<u32> = ch.touched.keys().copied().collect();
        let mut standing = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(mut t) = ch.touched.remove(&id) {
                self.step(cx, &mut ch, id, &mut t);
                standing.push((id, self.standing(id, &t)));
                ch.touched.insert(id, t);
            }
        }
        let arbitrageurs = self.takers.iter().flat_map(|t| t.arbitrageurs());
        let holding = arbitrageurs
            .map(|a| a.0)
            .filter(|a| self.is_holding(&ch, *a))
            .collect();
        self.close(cx, &mut ch);
        ch.shared.publish(standing, holding);
        self.changes = Some(ch);
    }

    /// Whether `id` is an arbitrageur that would lose track of something if
    /// it started again: its packages are in its memory and nowhere else.
    fn is_holding(&self, ch: &Changes, id: u32) -> bool {
        let Some(takers) = &self.takers else {
            return false;
        };
        if !takers.arbitrageurs().any(|a| a.0 == id) {
            return false;
        }
        let leaves = match ch.touched.get(&id).map(|t| &t.state) {
            None | Some(State::Running) => takers.has_packages(AgentId(id)),
            // What it had is closed.
            Some(State::Off) => false,
            // It had nothing when it was asked to start again.
            Some(State::Winding { then, .. } | State::Clearing { then, .. }) => then.is_none(),
            Some(State::Starting(_)) => false,
            Some(State::Closing { .. }) => true,
        };
        leaves || !self.held(id).is_empty()
    }

    fn standing(&self, id: u32, t: &Touched) -> Standing {
        let (stage, left, of) = match &t.state {
            State::Running => (Stage::Running, Decimal::ZERO, Decimal::ZERO),
            State::Off => (Stage::Off, Decimal::ZERO, Decimal::ZERO),
            State::Closing { of, .. } => (Stage::Closing, xyz(&self.held(id)), *of),
            _ => (Stage::Changing, Decimal::ZERO, Decimal::ZERO),
        };
        Standing {
            stage,
            left,
            of,
            at_once: t.at_once,
        }
    }

    /// The contracts `id` holds.
    fn held(&self, id: u32) -> Vec<Held> {
        let mut nets = self
            .board
            .as_ref()
            .map_or_else(Vec::new, |b| b.nets(AccountId(id)));
        nets.retain(|(i, q, _)| *i != SPOT && *q != 0);
        nets
    }

    fn slot_of(&mut self, id: u32) -> Option<&mut AgentSlot> {
        match self.who.get(&AgentId(id)).copied() {
            Some(Who::Linear(n)) => self.linear.get_mut(n).map(|(_, s)| s),
            Some(Who::Noise(n)) => self.noise.get_mut(n).map(|(_, s)| s),
            Some(Who::Desk(n)) => self.desks.slot(n),
            Some(_) => None,
            None => self.takers.as_mut()?.slot(AgentId(id)),
        }
    }

    fn take_change(&mut self, cx: &mut Cx<'_>, ch: &mut Changes, change: Change) {
        let now = cx.now();
        let id = change.agent;
        let mut t = ch.touched.remove(&id).unwrap_or_else(|| Touched {
            state: if self.slot_of(id).is_some() {
                State::Running
            } else {
                State::Off
            },
            granted: endowment_of(&self.cfg, id),
            at_once: false,
        });
        let then = match change.ask {
            Ask::CloseNow => {
                t.at_once = true;
                if let State::Closing { series, .. } = &mut t.state {
                    series.clear();
                }
                ch.touched.insert(id, t);
                return;
            }
            Ask::Stop => None,
            Ask::Run(spec) => Some(spec),
        };
        t.state = match t.state {
            // It closes already, or is off.
            s @ (State::Off | State::Closing { .. }) if then.is_none() => s,
            State::Off => State::Clearing {
                since: SimTime(0),
                then,
            },
            State::Running => {
                t.at_once = false;
                if self
                    .takers
                    .as_mut()
                    .is_some_and(|h| h.wind_down(AgentId(id)))
                {
                    State::Winding { since: now, then }
                } else {
                    self.stop(cx, ch, id);
                    State::Clearing { since: now, then }
                }
            }
            State::Winding { since, .. } => State::Winding { since, then },
            State::Clearing { since, .. } => State::Clearing { since, then },
            State::Starting(_) | State::Closing { .. } => State::Clearing { since: now, then },
        };
        if matches!(
            &t.state,
            State::Clearing { then: Some(_), .. } | State::Winding { then: Some(_), .. }
        ) {
            t.at_once = false;
        }
        ch.touched.insert(id, t);
    }

    /// `id` decides nothing more. A maker still hears of its orders, to
    /// cancel those on their way.
    fn stop(&mut self, cx: &mut Cx<'_>, ch: &mut Changes, id: u32) {
        let agent = AgentId(id);
        match self.who.get(&agent).copied() {
            Some(Who::Linear(n)) => {
                if let Some((m, slot)) = self.linear.get_mut(n) {
                    m.on_event(&mut AgentApi::new(slot, cx), &LmmEvent::Withdraw(true));
                }
            }
            Some(Who::Desk(n)) => self.desks.withdraw(cx, n),
            _ => {
                ch.muted.insert(agent);
                if let Some(t) = &mut self.takers {
                    t.mute(agent);
                }
            }
        }
        if let Some(slot) = self.slot_of(id) {
            slot.inbound = constants().inbound_latency;
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>, ch: &mut Changes, id: u32, t: &mut Touched) {
        let now = cx.now();
        let past = |since: SimTime, d: SimDuration| now.0 >= since.0.saturating_add(d.0);
        match &mut t.state {
            State::Running | State::Off => {}
            State::Winding { since, then } => {
                let working = self
                    .takers
                    .as_ref()
                    .is_some_and(|h| h.is_working(AgentId(id)));
                if !working || past(*since, WIND) {
                    let then = then.take();
                    self.stop(cx, ch, id);
                    t.state = State::Clearing { since: now, then };
                }
            }
            State::Clearing { since, then } => {
                // A maker cancels its own first.
                if now <= *since {
                    return;
                }
                let open = self
                    .board
                    .as_ref()
                    .map_or_else(Vec::new, |b| b.open_orders(AccountId(id)));
                if let Some(slot) = self.slot_of(id) {
                    for order in &open {
                        let _ =
                            AgentApi::new(slot, cx).submit(AgentCommand::Cancel { order: *order });
                    }
                }
                if !open.is_empty() || !past(*since, SETTLE) {
                    return;
                }
                ch.muted.insert(AgentId(id));
                if let Some(spec) = then.take() {
                    let (cash, base) = endowment(&self.cfg, &spec);
                    let more = ((cash - t.granted.0).max(0), (base - t.granted.1).max(0));
                    if more != (0, 0) {
                        t.granted = (t.granted.0 + more.0, t.granted.1 + more.1);
                        ch.grants.push(AccountAdjust {
                            account: AccountId(id),
                            cash: more.0,
                            base: more.1,
                        });
                    }
                    t.state = State::Starting(spec);
                    return;
                }
                t.state = State::Closing {
                    of: xyz(&self.held(id)),
                    series: BTreeMap::new(),
                };
                self.end_closed(id, t);
            }
            State::Starting(spec) => {
                ch.started = ch.started.saturating_add(1);
                let spec = spec.clone();
                let agent = AgentId(id);
                t.state = if self.start(cx, ch.started, agent, &spec) {
                    ch.muted.remove(&agent);
                    State::Running
                } else {
                    State::Off
                };
            }
            State::Closing { .. } => self.end_closed(id, t),
        }
    }

    /// Turns `id` off once nothing of its position is left.
    fn end_closed(&mut self, id: u32, t: &mut Touched) {
        if self.held(id).is_empty() {
            t.state = State::Off;
            if let Some(b) = &mut self.board {
                b.forget_desk(AccountId(id));
            }
        }
    }

    /// The orders of this second that close positions, within what the actors
    /// that run leave of the limit of orders. Each actor has a turn before any
    /// has a second one, and of its instruments the one that waited longest
    /// goes first, so what has no room now goes before the rest later.
    fn close(&mut self, cx: &mut Cx<'_>, ch: &mut Changes) {
        let now = cx.now();
        let is_closing = |t: &Touched| matches!(t.state, State::Closing { .. });
        if !ch.touched.values().any(is_closing) {
            return;
        }
        // One about to settle closes by itself.
        let quoted: BTreeMap<InstrumentId, (u64, bool)> = self
            .quoted(now)
            .map(|s| {
                let s = s.spec();
                let option = matches!(s.kind, InstrumentKind::Option { .. });
                (s.id, (s.max_qty.0, option))
            })
            .collect();
        let mut due = Vec::new();
        for (id, t) in &mut ch.touched {
            let State::Closing { series, .. } = &mut t.state else {
                continue;
            };
            let mut held = self.held(*id);
            held.retain(|(i, _, _)| quoted.contains_key(i));
            let mut own: Vec<_> = held
                .into_iter()
                .filter_map(|(i, q, _)| {
                    let pace = series.entry(i).or_insert(Pace {
                        next: now,
                        parts: CLOSE_PARTS,
                        held: 0,
                        idle: 0,
                    });
                    (pace.next <= now).then_some((pace.next, i, q))
                })
                .collect();
            own.sort_unstable();
            let turns = own.into_iter().enumerate();
            due.extend(turns.map(|(turn, (next, i, q))| (turn, next, *id, i, q)));
        }
        due.sort_unstable();
        let mut room = ch.shared.room();
        for (_, _, id, instrument, q) in due {
            if room == 0 {
                break;
            }
            let Some(t) = ch.touched.get_mut(&id) else {
                continue;
            };
            let State::Closing { series, .. } = &mut t.state else {
                continue;
            };
            let (Some(pace), Some((most, option))) =
                (series.get_mut(&instrument), quoted.get(&instrument))
            else {
                continue;
            };
            pace.wait(now, if t.at_once { RETRY } else { CLOSE_EVERY }, q);
            let top = self.feeds.first().map(|f| f.top(instrument));
            let best = top.and_then(|top| if q > 0 { top.bid } else { top.ask });
            // A book with nobody on the other side is asked nothing.
            let Some((price, shown)) = best else {
                continue;
            };
            let side = if q > 0 { Side::Sell } else { Side::Buy };
            let lots = q.unsigned_abs().min(*most);
            let (qty, kind) = if t.at_once {
                // What took none of the whole may take what it shows.
                let qty = if pace.idle > 0 {
                    lots.min(shown.0)
                } else {
                    lots
                };
                (qty, OrderKind::Market)
            } else {
                // What an order did not fill is shared by those to come. Past
                // the last one the best quote is no limit any more, only the
                // price is: thin books would take many minutes.
                let (to_go, late) = (pace.parts.max(1), pace.parts == 0);
                pace.parts = pace.parts.saturating_sub(1);
                let part = q.unsigned_abs().div_ceil(to_go);
                // The quotes move while the order is on its way.
                let slack = (price.0 / if *option { 50 } else { 500 }).max(1);
                let price = Ticks(if q > 0 {
                    price.0.saturating_sub(slack).max(1)
                } else {
                    price.0.saturating_add(slack)
                });
                let shown = if late { lots } else { shown.0 };
                let tif = Tif::Ioc;
                (lots.min(part).min(shown), OrderKind::Limit { price, tif })
            };
            if qty == 0 {
                continue;
            }
            if let Some(slot) = self.slot_of(id) {
                room -= 1;
                let _ = AgentApi::new(slot, cx).submit(AgentCommand::New {
                    instrument,
                    side,
                    qty: Lots(qty),
                    kind,
                    cl_ord_id: None,
                });
            }
        }
    }

    /// The instruments listed that a maker still quotes at `now`.
    fn quoted(&self, now: SimTime) -> impl Iterator<Item = &ValidatedSpec> {
        let live = self.roll.as_ref().map(|r| r.live.values());
        live.into_iter().flatten().filter(move |s| {
            s.spec()
                .dated
                .is_none_or(|d| d.expiry.0 > now.0.saturating_add(2 * MAKER_RETIRE_LEAD.0))
        })
    }

    /// Starts `agent` with `spec`, in its own place or, when the run never
    /// had it, after the others of its type. False when it is an agent of
    /// another type, which the roster never asks for.
    fn start(&mut self, cx: &mut Cx<'_>, started: u64, agent: AgentId, spec: &ActorSpec) -> bool {
        let now = cx.now();
        let account = AccountId(agent.0);
        let inbound = constants().inbound_latency;
        let seed = self.cfg.seed ^ started.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let nets = self
            .board
            .as_ref()
            .map_or_else(Vec::new, |b| b.nets(account));
        // As the venue tells a position it changed itself.
        let held: Vec<CoreOutput> = nets
            .iter()
            .map(|(instrument, position, _)| {
                CoreOutput::AdlClose(AdlFill {
                    exec: ExecId {
                        seq: Seq(0),
                        index: 0,
                    },
                    account,
                    instrument: *instrument,
                    lots: Lots(0),
                    position: *position,
                    cash: 0,
                    at_mark: false,
                })
            })
            .collect();
        let specs: Vec<ValidatedSpec> = self.quoted(now).cloned().collect();
        let who = self.who.get(&agent).copied();
        if who.is_none()
            && matches!(
                spec,
                ActorSpec::Maker(..) | ActorSpec::Desk(_) | ActorSpec::Noise(_)
            )
            && self.takers.as_ref().is_some_and(|t| t.has(agent))
        {
            return false;
        }
        match spec {
            ActorSpec::Maker(book, layout) => {
                let (m, refill) = linear_maker(*book, layout);
                let n = match who {
                    Some(Who::Linear(n)) if n < self.linear.len() => n,
                    None => {
                        let slot = AgentSlot::new(agent, account, m.descriptor(), inbound);
                        self.linear.push((m.clone(), slot));
                        self.refills.push((None, false));
                        self.who.insert(agent, Who::Linear(self.linear.len() - 1));
                        self.linear.len() - 1
                    }
                    Some(_) => return false,
                };
                self.refills[n] = (refill, false);
                let (maker, slot): &mut (LinearMarketMaker, AgentSlot) = &mut self.linear[n];
                *maker = m;
                let listed = specs.into_iter().map(LmmEvent::Listed);
                for event in listed.chain(held.into_iter().map(LmmEvent::Report)) {
                    maker.on_event(&mut AgentApi::new(slot, cx), &event);
                }
            }
            ActorSpec::Desk(layout) => {
                let at = match who {
                    Some(Who::Desk(n)) => Some(n),
                    None => None,
                    Some(_) => return false,
                };
                let n = self
                    .desks
                    .start(cx, (at, agent.0), layout, &specs, &held, inbound);
                if at.is_none() {
                    self.who.insert(agent, Who::Desk(n));
                    self.desk_ids.push(agent.0);
                }
                // Every maker of the options requotes in two passes from now
                // on, as in a run that starts with this desk.
                if layout.books.option {
                    for (m, _) in &mut self.options {
                        *m = m.clone().with_passes(true);
                    }
                }
            }
            ActorSpec::Noise(s) => return self.start_noise(cx, seed, agent, s),
            _ => {
                if who.is_some() {
                    return false;
                }
                let live = self.roll.as_ref().map(live_specs).unwrap_or_default();
                let listed: Vec<ValidatedSpec> = self
                    .roll
                    .as_ref()
                    .map(|r| r.live.values().cloned().collect())
                    .unwrap_or_default();
                let rate = self.activity.as_mut().map(|a| a.rate(now));
                let (Some(takers), Some(feed)) = (&mut self.takers, self.feeds.first()) else {
                    return false;
                };
                let seat = Seat {
                    agent,
                    seed,
                    inbound,
                    rate,
                    nets: &nets,
                    feed,
                    listed: &listed,
                    live: &live,
                    funding: self.cfg.funding,
                };
                if !takers.seat(cx, &seat, spec) {
                    return false;
                }
                if let ActorSpec::Parity(crate::takers::ParitySpec { latency, .. })
                | ActorSpec::Relation(crate::takers::RelationSpec { latency, .. }) = spec
                {
                    self.reports.set_latency(agent, latency.reports, seed);
                }
            }
        }
        if let Some(b) = &mut self.board {
            b.unhide(account);
        }
        true
    }

    fn start_noise(&mut self, cx: &mut Cx<'_>, seed: u64, agent: AgentId, s: &NoiseSpec) -> bool {
        let live = self.roll.as_ref().map(live_specs).unwrap_or_default();
        let weight = |x: &ValidatedSpec| s.weights.of(x.spec().kind) as usize;
        let config = NoiseConfig {
            instruments: live
                .iter()
                .flat_map(|x| std::iter::repeat_n(x.spec().id, weight(x)))
                .collect(),
            mean_gap: s.mean_gap,
            buy_per_mille: s.buy_per_mille,
            min_lots: Lots(s.min_lots),
            max_lots: Lots(s.max_lots),
        };
        let (Ok(mut trader), Some(profile)) = (
            NoiseTrader::new(seed, agent, config),
            self.cfg.takers.as_mut(),
        ) else {
            return false;
        };
        trader.set_rate(self.activity.as_mut().map(|a| a.rate(cx.now())));
        let n = match self.who.get(&agent).copied() {
            Some(Who::Noise(n)) if n < self.noise.len() => {
                if let Some(of) = profile.noise.get_mut(n) {
                    *of = *s;
                }
                let gone = std::mem::replace(&mut self.noise[n].0, trader);
                self.noise_past.0 += gone.sent();
                self.noise_past.1 += gone.late();
                n
            }
            None => {
                let account = AccountId(agent.0);
                let inbound = constants().inbound_latency;
                let slot = AgentSlot::new(agent, account, trader.descriptor(), inbound);
                // The weights are read by the trader's place.
                profile.noise.truncate(self.noise.len());
                profile.noise.push(*s);
                self.noise.push((trader, slot));
                self.who.insert(agent, Who::Noise(self.noise.len() - 1));
                self.noise.len() - 1
            }
            Some(_) => return false,
        };
        let (trader, slot) = &mut self.noise[n];
        trader.on_start(&mut AgentApi::new(slot, cx));
        if let Some(at) = trader.next_arrival().filter(|at| *at <= self.end) {
            let _ = cx.push_timer(at, Delivery::Wake(agent));
        }
        if let Some(b) = &mut self.board {
            b.unhide(AccountId(agent.0));
        }
        true
    }

    /// A wake of a retail trader: false for one of a trader that stopped, or
    /// of the one it was before a change.
    pub(super) fn wakes(&self, n: usize, agent: AgentId, now: SimTime) -> bool {
        self.changes.is_none()
            || (!self.muted(agent)
                && self
                    .noise
                    .get(n)
                    .is_some_and(|(t, _)| t.next_arrival() == Some(now)))
    }
}
