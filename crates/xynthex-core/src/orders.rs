//! Order commands and the core's order table (CORE 8.1, 8.3).
//!
//! The table holds every live order, keyed by [`OrderId`], with the
//! metadata the books do not carry (owner, account, `ClOrdId`, submit
//! time). A [`ClOrdId`] is unique per owner for the whole run (an external
//! session's while it is open): removing a terminal order from the table
//! does not free its `ClOrdId`.

pub use crate::ledger::PositionSide;
use std::collections::{BTreeMap, BTreeSet};
use xynthex_types::{
    AccountId, AgentId, ClOrdId, InstrumentId, Lots, OrderId, SessionId, SimTime, Ticks,
};

/// Order side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    /// Buy.
    Buy,
    /// Sell.
    Sell,
}

/// Who sends an order: an in-process agent or an external session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Owner {
    /// An agent.
    Agent(AgentId),
    /// An external session.
    Session(SessionId),
    /// The core's liquidation of an account (sub-step 2.9, ADR 0014): a
    /// privileged order, with no rate limit, no pre-trade check and no
    /// latency. Only the core builds it.
    Liquidation,
}

/// Time in force of a limit order. `Day` is not offered: the market runs
/// 24/7 (ADR 0003). GTD comes with the lifecycle slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tif {
    /// Good till cancelled: the remainder rests.
    Gtc,
    /// Immediate or cancel: the remainder is cancelled.
    Ioc,
    /// Fill or kill: all or nothing, checked before any fill.
    Fok,
}

/// What kind of order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrderKind {
    /// A limit order.
    Limit {
        /// Limit price in ticks.
        price: Ticks,
        /// Time in force.
        tif: Tif,
    },
    /// A market order. The core turns it into an IOC limit at the best
    /// opposite price plus or minus the instrument's collar.
    Market,
}

/// The execution flags of an order (issues #20, #21): none by default.
///
/// A flag is part of the recorded input and of the live order, so a
/// replace keeps it. An order with no flag encodes as it did before the
/// flags existed, in the input tape and in the checkpoint
/// (`docs/adr/0023-order-flags-and-mass-cancel.md`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct OrderFlags {
    /// Post only (maker only): the order is rejected, and nothing trades,
    /// if it would take liquidity on entry (its limit reaches the best
    /// opposite price), or on a replace (the order then stays as it was).
    pub post_only: bool,
    /// Reduce only (issue #21): the order may only reduce the account's
    /// position on its instrument. It is rejected unless its side reduces
    /// the position and its quantity, with the open quantity of the
    /// account's other reduce-only orders on that side, is at most the
    /// position's size; while it rests, it is cancelled when the position
    /// no longer covers it (`CancelReason::ReduceOnly`).
    pub reduce_only: bool,
    /// The leg of a hedged account the order trades (ADR 0028): `None` for
    /// a one way account and on spot. An order that closes its leg follows
    /// the reduce-only rules against that leg, whether or not
    /// `reduce_only` is set.
    pub leg: Option<PositionSide>,
    /// Iceberg (ADR 0031): at most this many lots of the order show in the
    /// book at a time; the rest is hidden, and each time what shows is
    /// filled the book shows this many again, at the back of its level.
    /// `None` for an order that shows whole.
    pub display: Option<Lots>,
}

/// The most times an iceberg order shows its display quantity: its quantity
/// is at most this many of them (ADR 0031), which bounds the fills that one
/// order can make of another.
pub const MAX_TRANCHES: u64 = 100;

// The derived form before ADR 0028, with `leg` last and only when set.
impl core::fmt::Debug for OrderFlags {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut d = f.debug_struct("OrderFlags");
        d.field("post_only", &self.post_only)
            .field("reduce_only", &self.reduce_only);
        if let Some(leg) = &self.leg {
            d.field("leg", leg);
        }
        if let Some(display) = &self.display {
            d.field("display", display);
        }
        d.finish()
    }
}

impl OrderFlags {
    /// No flag.
    pub const NONE: Self = Self {
        post_only: false,
        reduce_only: false,
        leg: None,
        display: None,
    };

    /// Post only.
    pub const POST_ONLY: Self = Self {
        post_only: true,
        reduce_only: false,
        leg: None,
        display: None,
    };

    /// Reduce only.
    pub const REDUCE_ONLY: Self = Self {
        post_only: false,
        reduce_only: true,
        leg: None,
        display: None,
    };

    /// True when no flag is set.
    #[must_use]
    pub const fn is_none(self) -> bool {
        !self.post_only && !self.reduce_only && self.leg.is_none() && self.display.is_none()
    }

    /// Whether an order of `side` with these flags may only reduce: it is
    /// reduce only, or it closes the leg it names (ADR 0028).
    #[must_use]
    pub const fn only_reduces(self, side: Side) -> bool {
        self.reduce_only
            || match self.leg {
                Some(leg) => leg.closed_by(matches!(side, Side::Buy)),
                None => false,
            }
    }

    /// The flags as the bits of one byte, as the input tape and the
    /// checkpoint carry them: bit 0 post only, bit 1 reduce only, bit 2 the
    /// long leg, bit 3 the short leg, bit 4 ([`Self::DISPLAY_BIT`]) a display
    /// quantity, whose lots follow the byte.
    #[must_use]
    pub const fn bits(self) -> u8 {
        let leg = match self.leg {
            None => 0,
            Some(PositionSide::Long) => 0b100,
            Some(PositionSide::Short) => 0b1000,
        };
        let display = match self.display {
            None => 0,
            Some(_) => Self::DISPLAY_BIT,
        };
        self.post_only as u8 | (self.reduce_only as u8) << 1 | leg | display
    }

    /// The bit of [`Self::bits`] that says a display quantity follows.
    pub const DISPLAY_BIT: u8 = 0b1_0000;

    /// The flags of `bits`, `None` when an unknown bit or both
    /// legs are set. [`Self::DISPLAY_BIT`] is unknown here: the reader of a
    /// form that carries the quantity takes the bit off and sets
    /// [`Self::display`].
    #[must_use]
    pub const fn from_bits(bits: u8) -> Option<Self> {
        let leg = match bits & !0b11 {
            0 => None,
            0b100 => Some(PositionSide::Long),
            0b1000 => Some(PositionSide::Short),
            _ => return None,
        };
        Some(Self {
            post_only: bits & 1 != 0,
            reduce_only: bits & 0b10 != 0,
            leg,
            display: None,
        })
    }
}

/// A new order.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct NewOrder {
    /// Sender.
    pub owner: Owner,
    /// Account the order trades for.
    pub account: AccountId,
    /// Client order id, unique per owner for the run.
    pub cl_ord_id: ClOrdId,
    /// Instrument.
    pub instrument: InstrumentId,
    /// Side.
    pub side: Side,
    /// Quantity in lots.
    pub qty: Lots,
    /// Limit or market.
    pub kind: OrderKind,
    /// Execution flags ([`OrderFlags::NONE`] for a plain order).
    pub flags: OrderFlags,
}

// The derived form before issue #20, with `flags` last and only when set:
// a plain order prints as it did, so the text tapes and their goldens keep
// their bytes.
impl core::fmt::Debug for NewOrder {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut d = f.debug_struct("NewOrder");
        d.field("owner", &self.owner)
            .field("account", &self.account)
            .field("cl_ord_id", &self.cl_ord_id)
            .field("instrument", &self.instrument)
            .field("side", &self.side)
            .field("qty", &self.qty)
            .field("kind", &self.kind);
        if !self.flags.is_none() {
            d.field("flags", &self.flags);
        }
        d.finish()
    }
}

/// A cancel of one live order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CancelOrder {
    /// Sender: the owner of the order, or, for an order of an external
    /// session, any open session of the same account (CORE 5.2 as amended;
    /// gateway.md 5.4). Replace and mass cancel stay own-orders-only.
    pub owner: Owner,
    /// The order.
    pub order: OrderId,
}

/// A replace of one live order (CORE 8.3.2): a new limit and a new open
/// quantity.
///
/// `qty` is the open quantity the order should have, compared with its
/// current open quantity (`leaves`), not with what it was submitted with.
/// At the same price, a smaller `qty` sizes the order down in place and
/// keeps its queue priority, and an equal `qty` changes nothing. A new
/// price or a larger `qty` cancels the order and adds it again with the
/// same `OrderId`: it goes to the back of the queue and may trade. A `qty`
/// of 0 is rejected; cancel the order instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReplaceOrder {
    /// Sender: only the owner of an order may replace it.
    pub owner: Owner,
    /// The order.
    pub order: OrderId,
    /// The new limit price in ticks.
    pub price: Ticks,
    /// The new open quantity in lots.
    pub qty: Lots,
}

/// A class 3 order command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrderCommand {
    /// A new order.
    New(NewOrder),
    /// A cancel.
    Cancel(CancelOrder),
    /// A replace.
    Replace(ReplaceOrder),
    /// A mass cancel (issue #22, CORE 5.2).
    MassCancel(MassCancel),
}

impl OrderCommand {
    /// The sender.
    #[must_use]
    pub const fn owner(&self) -> Owner {
        match self {
            Self::New(o) => o.owner,
            Self::Cancel(c) => c.owner,
            Self::Replace(r) => r.owner,
            Self::MassCancel(m) => m.owner,
        }
    }
}

/// A mass cancel (issue #22, CORE 5.2): cancels the live orders the sender
/// owns on its account, in `OrderId` order, filtered by instrument and by
/// side, and, with `triggers`, its open triggers under the same filters,
/// in trigger id order. Own orders only, as a cancel by `ClOrdId`: another
/// owner's order is never touched, also one of another session of the same
/// account. One input; its answer is one `MassCancelled` with the counts,
/// after the cancels it made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MassCancel {
    /// Sender: only its own orders and triggers are cancelled.
    pub owner: Owner,
    /// The sender's account (a session's must be the session's).
    pub account: AccountId,
    /// Only this instrument's; every instrument when `None`.
    pub instrument: Option<InstrumentId>,
    /// Only this side's; both when `None`.
    pub side: Option<Side>,
    /// Also the sender's open triggers.
    pub triggers: bool,
}

impl MassCancel {
    /// Whether the mass cancel reaches `entry`.
    #[must_use]
    pub fn matches(
        &self,
        owner: Owner,
        account: AccountId,
        instrument: InstrumentId,
        side: Side,
    ) -> bool {
        owner == self.owner
            && account == self.account
            && self.instrument.is_none_or(|i| i == instrument)
            && self.side.is_none_or(|s| s == side)
    }
}

/// A live order.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct OrderEntry {
    /// Its id.
    pub id: OrderId,
    /// Instrument.
    pub instrument: InstrumentId,
    /// Sender.
    pub owner: Owner,
    /// Account.
    pub account: AccountId,
    /// Client order id.
    pub cl_ord_id: ClOrdId,
    /// Side.
    pub side: Side,
    /// Limit price in ticks (the collar limit for a market order).
    pub limit: Ticks,
    /// Quantity submitted, adjusted by replaces: filled quantity plus
    /// `leaves`.
    pub qty: Lots,
    /// Quantity still open.
    pub leaves: Lots,
    /// Time in force as submitted to the book.
    pub tif: Tif,
    /// Submit time.
    pub t_submit: SimTime,
    /// The order's execution flags, as submitted: a replace keeps them.
    pub flags: OrderFlags,
}

// As for `NewOrder`: the derived form before issue #20, `flags` only when
// set.
impl core::fmt::Debug for OrderEntry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut d = f.debug_struct("OrderEntry");
        d.field("id", &self.id)
            .field("instrument", &self.instrument)
            .field("owner", &self.owner)
            .field("account", &self.account)
            .field("cl_ord_id", &self.cl_ord_id)
            .field("side", &self.side)
            .field("limit", &self.limit)
            .field("qty", &self.qty)
            .field("leaves", &self.leaves)
            .field("tif", &self.tif)
            .field("t_submit", &self.t_submit);
        if !self.flags.is_none() {
            d.field("flags", &self.flags);
        }
        d.finish()
    }
}

/// The `ClOrdId`s one owner has used, compacted: every id in
/// `1..=prefix` but the `freed` ones, and the ids in `extra`.
///
/// Agents and the liquidation take their ids from counters, so their ids
/// are dense from 1 and `extra` holds only the ids that arrived ahead of a
/// lower one (a drawn latency); the set is then bounded by the commands in
/// flight instead of growing with every order of the run (`docs/design/checkpoint.md`). An owner whose ids are not dense keeps
/// them in `extra`, as the plain set did. The ids used are exactly those
/// of the plain set: no duplicate is judged differently.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UsedIds {
    /// Every id in `1..=prefix` was used, but the `freed` ones.
    pub(crate) prefix: u64,
    /// Used ids outside `1..=prefix`.
    pub(crate) extra: BTreeSet<u64>,
    /// Ids in `1..=prefix` released by a trigger, for its child.
    pub(crate) freed: BTreeSet<u64>,
}

impl UsedIds {
    fn contains(&self, id: u64) -> bool {
        (id != 0 && id <= self.prefix && !self.freed.contains(&id)) || self.extra.contains(&id)
    }

    fn insert(&mut self, id: u64) {
        if self.freed.remove(&id) || (id != 0 && id <= self.prefix) {
            return;
        }
        self.extra.insert(id);
        while let Some(next) = self.prefix.checked_add(1)
            && self.extra.remove(&next)
        {
            self.prefix = next;
        }
    }

    fn remove(&mut self, id: u64) {
        if !self.extra.remove(&id) && id != 0 && id <= self.prefix {
            self.freed.insert(id);
        }
    }
}

impl crate::checkpoint::codec::Ck for UsedIds {
    fn put(&self, out: &mut Vec<u8>) -> crate::checkpoint::codec::R<()> {
        self.prefix.put(out)?;
        self.extra.put(out)?;
        self.freed.put(out)
    }
    /// Decodes and checks the compacted form: `extra` holds no id of
    /// `1..=prefix` nor `prefix + 1` (which would have joined it), and
    /// `freed` only ids of `1..=prefix`. Any other form is refused, so the
    /// set has one encoding and behaves as the plain set.
    fn get(d: &mut xynthex_types::xenc::Decoder<'_>) -> crate::checkpoint::codec::R<Self> {
        use crate::checkpoint::codec::Ck;
        let v = Self {
            prefix: Ck::get(d)?,
            extra: Ck::get(d)?,
            freed: Ck::get(d)?,
        };
        let in_prefix = |id: u64| id != 0 && id <= v.prefix;
        if v.extra.iter().any(|id| in_prefix(*id))
            || v.prefix
                .checked_add(1)
                .is_some_and(|n| v.extra.contains(&n))
            || v.freed.iter().any(|id| !in_prefix(*id))
        {
            return Err(crate::checkpoint::codec::invalid(
                "client ids not compacted",
            ));
        }
        Ok(v)
    }
}

/// The live orders and every `ClOrdId` in use.
///
/// A `ClOrdId` is unique per owner (CORE 7.1): an agent's and the
/// liquidation's for the run, compacted (`UsedIds`); an external
/// session's while it is open. A closed session can send no command
/// (`SessionNotOpen`), so its ids are dropped at its close.
#[derive(Debug, Default)]
pub struct OrderTable {
    /// Written only through [`crate::dirty::Journaled`]'s methods, so every
    /// write reaches the incremental scenario figures' journal.
    live: crate::dirty::Journaled<OrderId, OrderEntry>,
    cl_ord_ids: BTreeMap<Owner, UsedIds>,
    last_order_id: u64,
    /// The live orders that may only reduce (issue #21, and the closes of a
    /// hedged account's legs, ADR 0028): an index of `live`, kept
    /// by every write and rebuilt on restore, never recorded.
    reduce_only: BTreeSet<OrderId>,
    /// The live orders by account, instrument and side, in `OrderId` order
    /// within each: an index of `live` like `reduce_only`, so self-trade
    /// prevention reads one account's side and not the whole table (QA
    /// N116).
    by_side: BTreeSet<SideKey>,
}

/// `(account, instrument, side rank, order)`.
type SideKey = (AccountId, InstrumentId, u8, OrderId);

const fn side_key(e: &OrderEntry) -> SideKey {
    (e.account, e.instrument, side_rank(e.side), e.id)
}

const fn side_rank(side: Side) -> u8 {
    match side {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

impl OrderTable {
    /// An empty table; the first accepted order gets id 1.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The live order `id`.
    #[must_use]
    pub fn get(&self, id: OrderId) -> Option<&OrderEntry> {
        self.live.get(&id)
    }

    /// Every live order, in `OrderId` order.
    pub fn iter(&self) -> impl Iterator<Item = &OrderEntry> {
        self.live.values()
    }

    /// Number of live orders.
    #[must_use]
    pub fn len(&self) -> usize {
        self.live.len()
    }

    /// True if no order is live.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }

    /// True if `owner` has used `cl_ord_id` in this run (an external
    /// session: while it is open).
    #[must_use]
    pub fn cl_ord_id_used(&self, owner: Owner, cl_ord_id: ClOrdId) -> bool {
        self.cl_ord_ids
            .get(&owner)
            .is_some_and(|used| used.contains(cl_ord_id.0))
    }

    /// Records that `owner` used `cl_ord_id`. It stays used for the run
    /// (an external session's: until the session closes).
    pub fn use_cl_ord_id(&mut self, owner: Owner, cl_ord_id: ClOrdId) {
        self.cl_ord_ids
            .entry(owner)
            .or_default()
            .insert(cl_ord_id.0);
    }

    /// Frees a client id a trigger reserved, just before its child takes
    /// it (XM8-15a): the child's own admission marks it used again.
    pub fn release_cl_ord_id(&mut self, owner: Owner, cl_ord_id: ClOrdId) {
        if let Some(used) = self.cl_ord_ids.get_mut(&owner) {
            used.remove(cl_ord_id.0);
        }
    }

    /// Drops the client ids of a closed session: it can send no command
    /// again, so none of them can be judged a duplicate.
    pub(crate) fn forget_session(&mut self, session: SessionId) {
        self.cl_ord_ids.remove(&Owner::Session(session));
    }

    /// The client ids in use, per owner (the checkpoint).
    pub(crate) const fn used_ids(&self) -> &BTreeMap<Owner, UsedIds> {
        &self.cl_ord_ids
    }

    /// Ids kept by the client id table: the compacted prefixes count once
    /// each (a bound check for tests).
    #[must_use]
    pub fn cl_ord_id_entries(&self) -> usize {
        self.cl_ord_ids
            .values()
            .map(|u| 1 + u.extra.len() + u.freed.len())
            .sum()
    }

    /// Owners with a client id table entry.
    #[must_use]
    pub fn cl_ord_id_owners(&self) -> usize {
        self.cl_ord_ids.len()
    }

    /// The last order id taken.
    #[must_use]
    pub const fn last_order_id(&self) -> u64 {
        self.last_order_id
    }

    /// A table restored from a checkpoint: every live order is written
    /// through the journaled map, so the incremental records rebuild.
    pub(crate) fn restored(
        live: BTreeMap<OrderId, OrderEntry>,
        cl_ord_ids: BTreeMap<Owner, UsedIds>,
        last_order_id: u64,
    ) -> Self {
        let mut table = Self {
            live: crate::dirty::Journaled::default(),
            cl_ord_ids,
            last_order_id,
            reduce_only: BTreeSet::new(),
            by_side: BTreeSet::new(),
        };
        for (_, entry) in live {
            table.insert(entry);
        }
        table
    }

    /// The id the next accepted order will get, without taking it, or
    /// `None` if the counter is exhausted.
    #[must_use]
    pub fn peek_order_id(&self) -> Option<OrderId> {
        self.last_order_id.checked_add(1).map(OrderId)
    }

    /// Takes the id from [`Self::peek_order_id`] for an accepted order. A
    /// rejected order never calls this, so it consumes no id.
    pub(crate) fn take_order_id(&mut self, id: OrderId) {
        self.last_order_id = id.get();
    }

    /// Adds a live order.
    pub(crate) fn insert(&mut self, entry: OrderEntry) {
        if entry.flags.only_reduces(entry.side) {
            self.reduce_only.insert(entry.id);
        }
        if let Some(old) = self.live.insert(entry.id, entry) {
            self.by_side.remove(&side_key(&old));
        }
        self.by_side.insert(side_key(&entry));
    }

    /// The live orders of `account` on `side` of `instrument`, in `OrderId`
    /// order.
    pub fn of_side(
        &self,
        account: AccountId,
        instrument: InstrumentId,
        side: Side,
    ) -> impl Iterator<Item = &OrderEntry> {
        let rank = side_rank(side);
        self.by_side
            .range(
                (account, instrument, rank, OrderId(0))
                    ..=(account, instrument, rank, OrderId(u64::MAX)),
            )
            .filter_map(|(_, _, _, id)| self.live.get(id))
    }

    /// The live orders of `account`, in `OrderId` order, without a walk
    /// over the orders of the others.
    #[must_use]
    pub fn of_account(&self, account: AccountId) -> Vec<OrderEntry> {
        let first = (account, InstrumentId(0), 0, OrderId(0));
        let last = (account, InstrumentId(u32::MAX), u8::MAX, OrderId(u64::MAX));
        let own = self.by_side.range(first..=last);
        let mut own: Vec<OrderEntry> = own
            .filter_map(|(_, _, _, id)| self.live.get(id).copied())
            .collect();
        own.sort_unstable_by_key(|e| e.id);
        own
    }

    /// The live reduce-only orders, in `OrderId` order (issue #21).
    #[must_use]
    pub const fn reduce_only(&self) -> &BTreeSet<OrderId> {
        &self.reduce_only
    }

    /// Sets the leaves of the live order `id` (a fill); false if it is not
    /// live. The only update of an entry in place.
    pub(crate) fn set_leaves(&mut self, id: OrderId, leaves: Lots) -> bool {
        let Some(mut entry) = self.live.get(&id).copied() else {
            return false;
        };
        entry.leaves = leaves;
        self.live.insert(id, entry);
        true
    }

    /// Removes a terminal order. Its `ClOrdId` stays used.
    pub(crate) fn remove(&mut self, id: OrderId) -> Option<OrderEntry> {
        self.reduce_only.remove(&id);
        let old = self.live.remove(&id)?;
        self.by_side.remove(&side_key(&old));
        Some(old)
    }

    /// The orders written since the last call (inserted, resized or
    /// removed), in id order: the incremental scenario figures' hook.
    pub(crate) fn take_dirty(&self) -> BTreeSet<OrderId> {
        self.live.take_dirty()
    }

    /// The live orders of `instrument`, in `OrderId` order.
    #[must_use]
    pub fn of_instrument(&self, instrument: InstrumentId) -> Vec<OrderId> {
        self.live
            .values()
            .filter(|entry| entry.instrument == instrument)
            .map(|entry| entry.id)
            .collect()
    }

    /// A table whose last order id is `last`, to test exhaustion.
    #[cfg(test)]
    pub(crate) fn with_last_order_id(last: u64) -> Self {
        Self {
            last_order_id: last,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod journal_tests {
    use super::*;

    /// Issue #20: a plain order prints as before the flags, so text tapes
    /// and their goldens keep their bytes; a flagged one shows them.
    #[test]
    fn a_plain_order_prints_without_flags() {
        let o = NewOrder {
            owner: Owner::Agent(AgentId(1)),
            account: AccountId(1),
            cl_ord_id: ClOrdId(1),
            instrument: InstrumentId(1),
            side: Side::Buy,
            qty: Lots(1),
            kind: OrderKind::Market,
            flags: OrderFlags::NONE,
        };
        assert_eq!(
            format!("{o:?}"),
            "NewOrder { owner: Agent(AgentId(1)), account: AccountId(1), cl_ord_id: ClOrdId(1), \
             instrument: InstrumentId(1), side: Buy, qty: Lots(1), kind: Market }"
        );
        let flagged = NewOrder {
            flags: OrderFlags::POST_ONLY,
            ..o
        };
        assert!(format!("{flagged:?}").ends_with(
            "kind: Market, flags: OrderFlags { post_only: true, reduce_only: false } }"
        ));
    }

    fn entry(id: u64, account: u32) -> OrderEntry {
        OrderEntry {
            id: OrderId(id),
            instrument: InstrumentId(3),
            owner: Owner::Agent(AgentId(1)),
            account: AccountId(account),
            cl_ord_id: ClOrdId(id),
            side: Side::Buy,
            limit: Ticks(10),
            qty: Lots(5),
            leaves: Lots(5),
            tif: Tif::Gtc,
            t_submit: SimTime(0),
            flags: OrderFlags::NONE,
        }
    }

    /// Every write of the table marks its order for the incremental
    /// scenario records (`docs/design/margin-incremental.md` 3): an insert,
    /// a fill's resize and a removal; a resize of an order not live marks
    /// nothing; a take empties the journal.
    #[test]
    fn every_write_marks_its_order() {
        let mut t = OrderTable::new();
        t.insert(entry(1, 7));
        t.insert(entry(2, 8));
        assert_eq!(t.take_dirty(), BTreeSet::from([OrderId(1), OrderId(2)]));
        assert!(t.take_dirty().is_empty());
        assert!(t.set_leaves(OrderId(1), Lots(2)));
        assert_eq!(t.get(OrderId(1)).map(|e| e.leaves), Some(Lots(2)));
        assert!(!t.set_leaves(OrderId(9), Lots(1)));
        assert_eq!(t.take_dirty(), BTreeSet::from([OrderId(1)]));
        assert!(t.remove(OrderId(2)).is_some());
        assert!(t.remove(OrderId(2)).is_none());
        assert_eq!(t.take_dirty(), BTreeSet::from([OrderId(2)]));
    }

    /// `of_side` and `of_account` answer what a scan of the whole table does, in the same
    /// order, after inserts, a replace of a live id, fills, removals and a
    /// restore (QA N116).
    #[test]
    fn the_side_index_equals_a_scan() {
        fn check(t: &OrderTable) {
            for account in 6..9 {
                let scan = t.iter().filter(|e| e.account == AccountId(account));
                let scan: Vec<_> = scan.copied().collect();
                assert_eq!(t.of_account(AccountId(account)), scan);
                for instrument in 3..5 {
                    for side in [Side::Buy, Side::Sell] {
                        let (a, i) = (AccountId(account), InstrumentId(instrument));
                        let scan: Vec<_> = t
                            .iter()
                            .filter(|e| e.account == a && e.instrument == i && e.side == side)
                            .copied()
                            .collect();
                        let index: Vec<_> = t.of_side(a, i, side).copied().collect();
                        assert_eq!(index, scan);
                    }
                }
            }
            assert_eq!(t.by_side.len(), t.len());
        }
        let mut t = OrderTable::new();
        for id in 1..=40 {
            let mut e = entry(id, 6 + u32::try_from(id % 3).unwrap());
            e.instrument = InstrumentId(3 + u32::try_from(id % 2).unwrap());
            if id % 5 < 2 {
                e.side = Side::Sell;
            }
            t.insert(e);
        }
        check(&t);
        let mut moved = entry(4, 8);
        moved.side = Side::Sell;
        t.insert(moved);
        assert!(t.set_leaves(OrderId(7), Lots(1)));
        for id in [1, 4, 9, 40, 40] {
            t.remove(OrderId(id));
        }
        check(&t);
        assert_eq!(t.len(), 36);
        let live = t.iter().map(|e| (e.id, *e)).collect();
        check(&OrderTable::restored(live, BTreeMap::new(), 40));
    }

    /// The compacted client ids judge every id as the plain set of the
    /// run did (`docs/design/checkpoint.md`): uses in any
    /// order, ids that arrive ahead of lower ones, trigger reservations
    /// and their release, and id 0.
    #[test]
    fn compacted_client_ids_equal_the_plain_set() {
        let mut state = 7_u64;
        let mut next = move |m: u64| {
            // xorshift64: no arithmetic that could wrap.
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % m
        };
        let owner = Owner::Agent(AgentId(1));
        let mut t = OrderTable::new();
        let mut plain: BTreeSet<u64> = BTreeSet::new();
        let mut high = 0_u64;
        for _ in 0..20_000 {
            let id = match next(10) {
                0 => next(high + 2),
                1..=7 => {
                    high += 1 + next(3) / 2;
                    high.saturating_sub(next(4))
                }
                _ => high + next(3),
            };
            match next(8) {
                0 => {
                    t.release_cl_ord_id(owner, ClOrdId(id));
                    plain.remove(&id);
                }
                _ => {
                    assert_eq!(
                        t.cl_ord_id_used(owner, ClOrdId(id)),
                        plain.contains(&id),
                        "id {id}"
                    );
                    t.use_cl_ord_id(owner, ClOrdId(id));
                    plain.insert(id);
                }
            }
        }
        for id in 0..high + 3 {
            assert_eq!(t.cl_ord_id_used(owner, ClOrdId(id)), plain.contains(&id));
        }
    }

    /// Dense ids keep one entry whatever their number; a closed session's
    /// ids are dropped.
    #[test]
    fn dense_client_ids_are_bounded_and_a_closed_session_forgets_its_own() {
        let mut t = OrderTable::new();
        let agent = Owner::Agent(AgentId(1));
        for id in (1..=10_000)
            .rev()
            .collect::<Vec<u64>>()
            .chunks(2)
            .flat_map(|c| c.iter().rev())
        {
            t.use_cl_ord_id(agent, ClOrdId(*id));
        }
        assert_eq!(t.cl_ord_id_entries(), 1);
        assert!(t.cl_ord_id_used(agent, ClOrdId(10_000)));
        assert!(!t.cl_ord_id_used(agent, ClOrdId(10_001)));
        let session = Owner::Session(SessionId(3));
        t.use_cl_ord_id(session, ClOrdId(5));
        assert!(t.cl_ord_id_used(session, ClOrdId(5)));
        t.forget_session(SessionId(3));
        assert!(!t.cl_ord_id_used(session, ClOrdId(5)));
        assert_eq!(t.cl_ord_id_entries(), 1);
    }

    /// A client id table that is not compacted is refused by the decoder:
    /// an id of the prefix in `extra`, the id after the prefix in `extra`,
    /// a freed id outside the prefix.
    #[test]
    fn a_client_id_table_that_is_not_compacted_is_refused() {
        use crate::checkpoint::codec::{bytes_of, value_of};
        let ok = UsedIds {
            prefix: 5,
            extra: [9].into_iter().collect(),
            freed: [2].into_iter().collect(),
        };
        assert_eq!(value_of::<UsedIds>(&bytes_of(&ok).unwrap()).unwrap(), ok);
        for (extra, freed) in [(vec![3], vec![]), (vec![6], vec![]), (vec![], vec![7])] {
            let bad = UsedIds {
                prefix: 5,
                extra: extra.into_iter().collect(),
                freed: freed.into_iter().collect(),
            };
            assert!(value_of::<UsedIds>(&bytes_of(&bad).unwrap()).is_err());
        }
    }
}
