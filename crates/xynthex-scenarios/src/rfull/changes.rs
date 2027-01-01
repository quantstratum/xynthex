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
use xynthex_driver::feed::FeedMessage;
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
/// The most times the wait of a position doubles while its orders do nothing.
const DOUBLINGS: u32 = 2;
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
    /// What was held at the last turn with an order: the same at the next one,
    /// it did nothing.
    held: Option<i64>,
    /// The turns in a row that did nothing, up to [`DOUBLINGS`].
    idle: u32,
}

impl Pace {
    /// A turn starts in the second of `now`, with an order and `q` held: the next one waits
    /// `every`, and twice as long for each turn in a row that did nothing.
    fn sent(&mut self, now: SimTime, every: SimDuration, q: i64) {
        self.idle = if self.held == Some(q) {
            self.idle.saturating_add(1).min(DOUBLINGS)
        } else {
            0
        };
        self.held = Some(q);
        self.parts = self.parts.saturating_sub(1);
        let wait = every.0.saturating_mul(1 << self.idle);
        self.next = SimTime(now.0.saturating_add(wait));
    }
}

/// A position whose turn to close came.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Due {
    /// Since when.
    since: SimTime,
    account: u32,
    instrument: InstrumentId,
    /// What is held.
    q: i64,
    /// The most an order of it may ask for.
    lots: u64,
    option: bool,
    /// The orders still to come, or none when it closes at once.
    parts: Option<u64>,
    /// It had an order in this turn.
    again: bool,
}

impl Due {
    /// The book it closes in: the instrument and whether it sells.
    const fn book(&self) -> (InstrumentId, bool) {
        (self.instrument, self.q > 0)
    }
}

/// The side a close trades against, when it `sells` or not.
const fn against(sells: bool) -> Side {
    if sells { Side::Buy } else { Side::Sell }
}

/// An order that closes a part of `of`.
struct Closing {
    of: Due,
    qty: u64,
    kind: OrderKind,
}

/// Takes up to `want` lots of what `levels` still show, the best first and
/// none past `last`.
fn take_shown(levels: &mut [(Ticks, Lots)], want: u64, last: impl Fn(Ticks) -> bool) -> u64 {
    let mut left = want;
    for (_, shown) in levels.iter_mut().take_while(|(p, _)| last(*p)) {
        let of = left.min(shown.0);
        shown.0 -= of;
        left -= of;
    }
    want - left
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
    /// Those whose turn came this second in a book with nobody in it.
    waiting: BTreeMap<(InstrumentId, bool), Vec<Due>>,
    /// Those of this second that want more than their book had: they wait
    /// for it too once it is empty.
    more: BTreeMap<(InstrumentId, bool), Vec<Due>>,
    /// The orders that can still close positions in this second.
    spare: u64,
    /// When this second began, at the marks.
    second: SimTime,
}

impl Changes {
    pub(super) const fn new(shared: Arc<LiveActors>) -> Self {
        Self {
            shared,
            touched: BTreeMap::new(),
            grants: Vec::new(),
            muted: BTreeSet::new(),
            started: 0,
            waiting: BTreeMap::new(),
            more: BTreeMap::new(),
            spare: 0,
            second: SimTime(0),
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

    /// The orders of this second that close positions. What a book shows is
    /// shared by those that close in it, the one that waited longest first:
    /// who is left without waits for the next second, and no order goes to a
    /// book with nothing left. All the orders are within what the actors that
    /// run leave of the limit: each actor has one before any has a second.
    /// A book found empty is looked at again when somebody quotes in it
    /// ([`RFullHooks::refilled`]).
    fn close(&mut self, cx: &mut Cx<'_>, ch: &mut Changes) {
        let now = cx.now();
        ch.waiting.clear();
        ch.more.clear();
        ch.spare = ch.shared.room();
        ch.second = now;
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
            for (i, q, _) in self.held(*id) {
                let Some((most, option)) = quoted.get(&i) else {
                    continue;
                };
                let pace = series.entry(i).or_insert(Pace {
                    next: now,
                    parts: CLOSE_PARTS,
                    held: None,
                    idle: 0,
                });
                if pace.next <= now {
                    let parts = (!t.at_once).then_some(pace.parts);
                    due.push(Due {
                        since: pace.next,
                        account: *id,
                        instrument: i,
                        q,
                        lots: q.unsigned_abs().min(*most),
                        option: *option,
                        parts,
                        again: false,
                    });
                }
            }
        }
        due.sort_unstable();
        self.share(cx, ch, due);
    }

    /// Closes in the books that were empty this second and where `message`
    /// says that somebody quotes: takers can empty a book as fast as it
    /// fills, and a look once a second may never find it otherwise.
    pub(super) fn refilled(&mut self, cx: &mut Cx<'_>, message: &FeedMessage) {
        let FeedMessage::Deltas(deltas) = message else {
            return;
        };
        if self
            .changes
            .as_ref()
            .is_none_or(|c| c.waiting.is_empty() && c.more.is_empty())
        {
            return;
        }
        let Some(mut ch) = self.changes.take() else {
            return;
        };
        for d in deltas {
            let sells = against(true) == d.side;
            let book = (d.instrument, sells);
            if d.qty.0 > 0 {
                if let Some(due) = ch.waiting.remove(&book) {
                    self.share(cx, &mut ch, due);
                }
            } else if ch.more.contains_key(&book) && self.is_empty(d.instrument, d.side) {
                let more = ch.more.remove(&book).unwrap_or_default();
                ch.waiting.entry(book).or_default().extend(more);
            }
        }
        self.changes = Some(ch);
    }

    /// Whether the book shows nobody on `side`.
    fn is_empty(&self, instrument: InstrumentId, side: Side) -> bool {
        self.feeds.first().is_none_or(|f| {
            let top = f.top(instrument);
            match side {
                Side::Buy => top.bid.is_none(),
                Side::Sell => top.ask.is_none(),
            }
        })
    }

    /// Sends the orders of `due`, in its order, for what the books show. Who
    /// wants more than there is goes on when the book fills again.
    fn share(&mut self, cx: &mut Cx<'_>, ch: &mut Changes, due: Vec<Due>) {
        let mut books = BTreeMap::new();
        let mut turns: BTreeMap<u32, usize> = BTreeMap::new();
        let mut orders = Vec::new();
        for d in due {
            let Due {
                account,
                instrument,
                q,
                lots,
                option,
                parts,
                ..
            } = d;
            let Some(feed) = self.feeds.first() else {
                continue;
            };
            let (best, levels) = books.entry(d.book()).or_insert_with(|| {
                let levels = feed.levels(instrument, against(q > 0));
                (levels.first().map(|l| l.0), levels)
            });
            let Some(best) = *best else {
                ch.waiting.entry(d.book()).or_default().push(d);
                continue;
            };
            let (qty, kind) = if let Some(parts) = parts {
                // What an order did not fill is shared by those to come. Past
                // the last one the best price is no limit any more, only the
                // order's own is: thin books would take many minutes.
                let part = lots.min(q.unsigned_abs().div_ceil(parts.max(1)));
                // The quotes move while the order is on its way.
                let slack = (best.0 / if option { 50 } else { 500 }).max(1);
                let price = Ticks(if q > 0 {
                    best.0.saturating_sub(slack).max(1)
                } else {
                    best.0.saturating_add(slack)
                });
                let last = if parts == 0 { price } else { best };
                let within = |p: Ticks| if q > 0 { p >= last } else { p <= last };
                let tif = Tif::Ioc;
                (
                    take_shown(levels, part, within),
                    OrderKind::Limit { price, tif },
                )
            } else {
                (take_shown(levels, lots, |_| true), OrderKind::Market)
            };
            if qty == 0 {
                ch.more.entry(d.book()).or_default().push(d);
                continue;
            }
            let turn = turns.entry(account).or_default();
            orders.push((*turn, Closing { of: d, qty, kind }));
            *turn += 1;
        }
        // Stable: within a turn, the one that waited longest goes first.
        orders.sort_by_key(|(turn, _)| *turn);
        for (_, Closing { of, qty, kind }) in orders {
            if ch.spare == 0 {
                break;
            }
            let Some(t) = ch.touched.get_mut(&of.account) else {
                continue;
            };
            let State::Closing { series, .. } = &mut t.state else {
                continue;
            };
            let Some(pace) = series.get_mut(&of.instrument) else {
                continue;
            };
            let every = if t.at_once { RETRY } else { CLOSE_EVERY };
            if !of.again {
                pace.sent(ch.second, every, of.q);
            }
            ch.spare -= 1;
            // What it sent counts as closed until its next turn, which comes
            // a second or more after the last order of this one, and no order
            // takes longer to arrive: it never closes more than it holds.
            let lots = of.lots - qty;
            if of.parts.is_none() && lots > 0 {
                let rest = Due {
                    lots,
                    again: true,
                    ..of
                };
                ch.more.entry(of.book()).or_default().push(rest);
            }
            if let Some(slot) = self.slot_of(of.account) {
                let _ = AgentApi::new(slot, cx).submit(AgentCommand::New {
                    instrument: of.instrument,
                    side: against(of.q < 0),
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
