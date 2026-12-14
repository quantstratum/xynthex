//! The order bookkeeping both mappings share (ADR 0016 section 5): known
//! and pending orders, remembered cancels, the cancels awaiting an outcome,
//! the `ClOrdId`s the agent assigns, the plan of one decision and its drop
//! rule. Generic over the key that names an instrument: a profile index in
//! `xynthex_rl::account`, an `InstrumentId` in [`crate::options`].

use std::collections::{BTreeMap, BTreeSet};
use xynthex_core::orders::{OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::{CancelReject, CoreOutput};
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::feed::Top;
use xynthex_types::{AgentId, ClOrdId, InstrumentId, Lots, OrderId, Ticks};

/// The class of a planned command, for the drop rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// A `New`.
    New,
    /// A `Replace`.
    Replace,
    /// A `Cancel`.
    Cancel,
}

/// A command of one decision's plan, before the drop rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Planned {
    /// Cancel a known order.
    Cancel(OrderId),
    /// Replace a known order's price and quantity.
    Replace(OrderId, Ticks, Lots),
    /// A new order on the planned key.
    New(Side, OrderKind, Lots),
}

impl Planned {
    /// Its class.
    #[must_use]
    pub const fn class(&self) -> Class {
        match self {
            Self::Cancel(_) => Class::Cancel,
            Self::Replace(..) => Class::Replace,
            Self::New(..) => Class::New,
        }
    }
}

/// A quote side not sent for want of a price (no observed touch) or a
/// size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Skipped;

/// The agent's order bookkeeping, from its delivered reports.
#[derive(Debug, Clone)]
pub struct Orders<K> {
    agent: AgentId,
    known: BTreeMap<OrderId, (K, Side)>,
    pending: BTreeMap<ClOrdId, (K, Side)>,
    /// Cancels of pending orders, issued once their `Accepted` arrives.
    remembered: BTreeSet<ClOrdId>,
    /// Remembered cancels whose order is now known: issued at the next
    /// decision.
    due: BTreeSet<OrderId>,
    /// Cancels sent and not yet answered.
    unanswered: BTreeSet<OrderId>,
    last_cl: u64,
    rejects: u64,
}

impl<K: Copy + Eq + Ord> Orders<K> {
    /// No orders, for `agent`.
    #[must_use]
    pub const fn new(agent: AgentId) -> Self {
        Self {
            agent,
            known: BTreeMap::new(),
            pending: BTreeMap::new(),
            remembered: BTreeSet::new(),
            due: BTreeSet::new(),
            unanswered: BTreeSet::new(),
            last_cl: 0,
            rejects: 0,
        }
    }

    /// The agent.
    #[must_use]
    pub const fn agent(&self) -> AgentId {
        self.agent
    }

    /// True for an owner that is this agent.
    #[must_use]
    pub fn mine(&self, owner: &Owner) -> bool {
        *owner == Owner::Agent(self.agent)
    }

    /// The rejects delivered so far.
    #[must_use]
    pub const fn rejects(&self) -> u64 {
        self.rejects
    }

    /// Takes one execution report: the order bookkeeping part.
    pub fn absorb(&mut self, output: &CoreOutput) {
        match output {
            CoreOutput::Accepted {
                order,
                owner,
                cl_ord_id,
                ..
            } if self.mine(owner) => {
                if let Some(p) = self.pending.remove(cl_ord_id) {
                    self.known.insert(*order, p);
                    if self.remembered.remove(cl_ord_id) {
                        self.due.insert(*order);
                    }
                }
            }
            CoreOutput::Rejected {
                owner, cl_ord_id, ..
            } if self.mine(owner) => {
                self.pending.remove(cl_ord_id);
                self.remembered.remove(cl_ord_id);
                self.rejects = self.rejects.saturating_add(1);
            }
            CoreOutput::ReplaceRejected { owner, .. } if self.mine(owner) => {
                self.rejects = self.rejects.saturating_add(1);
            }
            CoreOutput::CancelRejected {
                owner,
                order,
                reason,
            } if self.mine(owner) => {
                self.unanswered.remove(order);
                self.rejects = self.rejects.saturating_add(1);
                if *reason == CancelReject::UnknownOrder {
                    self.known.remove(order);
                    self.due.remove(order);
                }
            }
            CoreOutput::Done { order, .. } => {
                self.known.remove(order);
                self.due.remove(order);
                self.unanswered.remove(order);
            }
            _ => {}
        }
    }

    /// Known orders on `k`, of `side` if given, ascending.
    pub fn known_on(&self, k: K, side: Option<Side>) -> Vec<OrderId> {
        self.known
            .iter()
            .filter(|(_, (i, s))| *i == k && side.is_none_or(|w| *s == w))
            .map(|(o, _)| *o)
            .collect()
    }

    /// Every known order with its key, ascending.
    pub fn known(&self) -> impl Iterator<Item = (OrderId, K)> + '_ {
        self.known.iter().map(|(o, (k, _))| (*o, *k))
    }

    /// Pending orders on `(k, side)`.
    #[must_use]
    pub fn pending_on(&self, k: K, side: Side) -> usize {
        self.pending
            .values()
            .filter(|(i, s)| *i == k && *s == side)
            .count()
    }

    /// Known and pending orders on `(k, side)`.
    pub fn side_count(&self, k: K, side: Side) -> usize {
        self.known_on(k, Some(side)).len() + self.pending_on(k, side)
    }

    /// Known and pending orders on `k`.
    pub fn open_on(&self, k: K) -> usize {
        self.known.values().filter(|(i, _)| *i == k).count()
            + self.pending.values().filter(|(i, _)| *i == k).count()
    }

    /// Known orders on `k` with a cancel awaiting its outcome.
    pub fn unanswered_on(&self, k: K) -> usize {
        self.unanswered
            .iter()
            .filter(|o| self.known.get(o).is_some_and(|(i, _)| *i == k))
            .count()
    }

    /// True when a cancel of `order` awaits its outcome.
    #[must_use]
    pub fn is_unanswered(&self, order: OrderId) -> bool {
        self.unanswered.contains(&order)
    }

    /// Remembered cancels now due, with their keys.
    pub fn due(&self) -> Vec<(OrderId, K)> {
        self.due
            .iter()
            .filter_map(|o| self.known.get(o).map(|(k, _)| (*o, *k)))
            .collect()
    }

    /// The next `ClOrdId` the agent assigns.
    pub fn next_cl(&mut self) -> ClOrdId {
        self.last_cl = self.last_cl.saturating_add(1);
        ClOrdId(self.last_cl)
    }

    /// Remembers a cancel of every pending order on `(k, side)`.
    pub fn remember_cancels(&mut self, k: K, side: Option<Side>) {
        let cls: Vec<ClOrdId> = self
            .pending
            .iter()
            .filter(|(_, (i, s))| *i == k && side.is_none_or(|w| *s == w))
            .map(|(c, _)| *c)
            .collect();
        self.remembered.extend(cls);
    }

    /// A later quote on `(k, side)` voids its remembered cancels.
    pub fn void_cancels(&mut self, k: K, side: Side) {
        let pending = &self.pending;
        self.remembered
            .retain(|c| !pending.get(c).is_some_and(|p| *p == (k, side)));
        let known = &self.known;
        self.due
            .retain(|o| !known.get(o).is_some_and(|p| *p == (k, side)));
    }

    /// The quote of one side at `price` and `qty` (ADR 0016 section 5): a
    /// `Replace` of the first known order on the side, nothing while one is
    /// pending, else a `New` GTC limit. `None` for either input skips the
    /// side and returns [`Skipped`] so that the caller counts it.
    ///
    /// # Errors
    ///
    /// [`Skipped`] without a price or a quantity.
    pub fn quote(
        &mut self,
        k: K,
        side: Side,
        price: Option<Ticks>,
        qty: Option<Lots>,
    ) -> Result<Option<Planned>, Skipped> {
        let (Some(price), Some(qty)) = (price, qty) else {
            return Err(Skipped);
        };
        self.void_cancels(k, side);
        Ok(if let Some(order) = self.known_on(k, Some(side)).first() {
            Some(Planned::Replace(*order, price, qty))
        } else if self.pending_on(k, side) > 0 {
            None
        } else {
            Some(Planned::New(
                side,
                OrderKind::Limit {
                    price,
                    tif: Tif::Gtc,
                },
                qty,
            ))
        })
    }

    /// Applies the drop rule to `plan` (news first, then replaces, then
    /// cancels, each from the end) to at most `max_commands`, and submits
    /// the rest in order, moving the bookkeeping. Returns the commands and
    /// the number dropped.
    pub fn submit(
        &mut self,
        mut plan: Vec<(K, Planned)>,
        max_commands: u64,
        instrument: impl Fn(K) -> InstrumentId,
    ) -> (Vec<AgentCommand>, u64) {
        let mut dropped = 0_u64;
        let max = usize::try_from(max_commands).unwrap_or(usize::MAX);
        while plan.len() > max {
            let drop = [Class::New, Class::Replace, Class::Cancel]
                .into_iter()
                .find_map(|c| plan.iter().rposition(|(_, p)| p.class() == c));
            let Some(at) = drop else { break };
            plan.remove(at);
            dropped = dropped.saturating_add(1);
        }
        let mut commands = Vec::with_capacity(plan.len());
        for (k, planned) in plan {
            commands.push(match planned {
                Planned::Cancel(order) => {
                    self.due.remove(&order);
                    self.unanswered.insert(order);
                    AgentCommand::Cancel { order }
                }
                Planned::Replace(order, price, qty) => AgentCommand::Replace { order, price, qty },
                Planned::New(side, kind, qty) => {
                    let cl = self.next_cl();
                    self.pending.insert(cl, (k, side));
                    AgentCommand::New {
                        instrument: instrument(k),
                        side,
                        qty,
                        kind,
                        cl_ord_id: Some(cl),
                    }
                }
            });
        }
        (commands, dropped)
    }
}

/// The price `offset` ticks from the observed mid on `side`, as
/// market-maker-rs counts offsets (`InstrumentSpace::bid_offsets_ticks`):
/// below the mid rounded down for a bid, above it rounded up for an ask;
/// `None` without both sides of the touch or at a price of 0.
pub fn mid_offset_price(top: &Top, side: Side, offset: u16) -> Option<Ticks> {
    let mid2 = match (top.bid, top.ask) {
        (Some((b, _)), Some((a, _))) => b.0.checked_add(a.0)?,
        _ => return None,
    };
    let off = u128::from(offset);
    let p = match side {
        Side::Buy => (mid2 / 2).checked_sub(off)?,
        Side::Sell => mid2.div_ceil(2).checked_add(off)?,
    };
    (p > 0).then_some(Ticks(p))
}
