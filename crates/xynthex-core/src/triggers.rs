//! Stop and trigger orders (XM8-15a; `docs/design/core-sequencer.md`,
//! "Trigger orders").
//!
//! A trigger is a taped input: [`TriggerCommand::Place`] rests a trigger in
//! the venue's [`Triggers`] table and [`TriggerCommand::Cancel`] removes
//! one. A trigger is evaluated only at fixed points inside an input,
//! against the values that input produced: a trade price (`Last`) from the
//! input's own trades, the marks of a marks step (`Mark`), the index of an
//! index step (`Index`). Nothing is evaluated on wall time, so the fires
//! are a function of the tape alone.
//!
//! A fired trigger becomes a child [`NewOrder`] submitted inside the same
//! input, after the input's own outputs. Its trades are new `Last` values
//! and may fire further triggers: the cascade is capped per input, and the
//! triggers past the cap are deferred, with a [`TriggerEvent::Deferred`],
//! to the next input, where they fire first.
//!
//! The table is venue state: [`Triggers::to_bytes`] is its canonical
//! `xenc` encoding and [`Triggers::from_bytes`] restores it; no state hash
//! reads it. A run without triggers emits no trigger output and skips the
//! evaluation, so it keeps its tape and its run hashes.

use crate::orders::{NewOrder, OrderFlags, OrderKind, Owner, PositionSide, Side, Tif};
use std::collections::{BTreeMap, BTreeSet};
use xynthex_types::xenc::{Decode, Decoder, Encode, XencError};
use xynthex_types::{AccountId, AgentId, ClOrdId, Decimal, InstrumentId, Lots, SessionId, Ticks};

/// The default cascade cap: the most triggers one input fires.
pub const DEFAULT_CASCADE_CAP: u32 = 64;

/// The id the venue gives an accepted trigger: 1, 2, ... in placement
/// order, so ascending ids are ascending input seqs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TriggerId(pub u64);

/// The value a trigger watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TriggerSource {
    /// The instrument's mark, at a marks step.
    Mark,
    /// The price of the instrument's last trade in the input.
    Last,
    /// The index, at an index step.
    Index,
}

/// The comparison that fires a trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TriggerOp {
    /// Fires when the value is at or above the level.
    AtOrAbove,
    /// Fires when the value is at or below the level.
    AtOrBelow,
}

/// The child order a trigger sends when it fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerChild {
    /// A market order (within the instrument's collar).
    Market,
    /// A limit order.
    Limit {
        /// Its price.
        price: Ticks,
        /// Its time in force.
        tif: Tif,
    },
}

/// A trigger to rest.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlaceTrigger {
    /// Who sends it; the child has the same owner.
    pub owner: Owner,
    /// Its account.
    pub account: AccountId,
    /// The client id, unique among the account's open triggers; the child
    /// order carries it.
    pub cl_ord_id: ClOrdId,
    /// The instrument of the child.
    pub instrument: InstrumentId,
    /// The child's side.
    pub side: Side,
    /// The child's quantity.
    pub qty: Lots,
    /// The value watched.
    pub source: TriggerSource,
    /// The comparison.
    pub op: TriggerOp,
    /// The level, in ticks of the instrument.
    pub level: Ticks,
    /// The child order.
    pub child: TriggerChild,
    /// The child may only reduce the position, checked when it fires.
    pub reduce_only: bool,
    /// An OCO group: when one trigger of the group fires, the account's
    /// other open triggers of the group are cancelled.
    pub oco: Option<u64>,
    /// The leg of a hedged account the child trades (ADR 0028). A trigger
    /// that closes its leg is clipped to it when it fires, as a reduce-only
    /// one is to the position.
    pub leg: Option<PositionSide>,
}

// The derived form before ADR 0028, with the legs last and only when set:
// run goldens hash this text.
impl core::fmt::Debug for PlaceTrigger {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut d = f.debug_struct("PlaceTrigger");
        d.field("owner", &self.owner)
            .field("account", &self.account)
            .field("cl_ord_id", &self.cl_ord_id)
            .field("instrument", &self.instrument)
            .field("side", &self.side)
            .field("qty", &self.qty)
            .field("source", &self.source)
            .field("op", &self.op)
            .field("level", &self.level)
            .field("child", &self.child)
            .field("reduce_only", &self.reduce_only)
            .field("oco", &self.oco);
        if let Some(leg) = &self.leg {
            d.field("leg", leg);
        }
        d.finish()
    }
}

impl PlaceTrigger {
    /// Whether the child may only reduce: the trigger is reduce only, or it
    /// closes the leg it names.
    #[must_use]
    pub const fn only_reduces(&self) -> bool {
        self.flags().only_reduces(self.side)
    }

    const fn flags(&self) -> OrderFlags {
        OrderFlags {
            post_only: false,
            display: None,
            reduce_only: self.reduce_only,
            leg: self.leg,
        }
    }
}

/// A trigger to cancel, by its client id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CancelTrigger {
    /// Who sends it.
    pub owner: Owner,
    /// Its account.
    pub account: AccountId,
    /// The trigger's client id.
    pub cl_ord_id: ClOrdId,
}

/// A trigger command: a class 3 input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerCommand {
    /// Rest a trigger.
    Place(PlaceTrigger),
    /// Cancel one.
    Cancel(CancelTrigger),
}

impl TriggerCommand {
    /// The command's owner.
    #[must_use]
    pub const fn owner(&self) -> Owner {
        match self {
            Self::Place(p) => p.owner,
            Self::Cancel(c) => c.owner,
        }
    }

    /// The command's account.
    #[must_use]
    pub const fn account(&self) -> AccountId {
        match self {
            Self::Place(p) => p.account,
            Self::Cancel(c) => c.account,
        }
    }

    /// The command's client id.
    #[must_use]
    pub const fn cl_ord_id(&self) -> ClOrdId {
        match self {
            Self::Place(p) => p.cl_ord_id,
            Self::Cancel(c) => c.cl_ord_id,
        }
    }
}

/// Why a trigger command was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerReject {
    /// The account is not one of the run's.
    UnknownAccount,
    /// The instrument is not listed.
    UnknownInstrument,
    /// A zero quantity, a level or limit price that is zero or whose
    /// price does not fit, or an instrument that has expired.
    Invalid,
    /// The owner already used this client id in the run, for an order or
    /// a trigger.
    DuplicateClOrdId,
    /// No open trigger of the account has this client id.
    UnknownTrigger,
    /// The trigger is another owner's, and the requesting owner never
    /// used the client id.
    NotOwner,
    /// The session's checks refused it (gateway.md 5.4).
    Session,
    /// The quantity is outside the instrument's `[min_qty, max_qty]`
    /// (checked at placement, CORE 8.3.5). Below `min_qty` only a
    /// reduce-only trigger that closes the account's whole position is
    /// placed, the dust close.
    QuantityOutOfRange,
    /// The trigger names a leg on a one way account or on spot, or names
    /// none on a derivative of a hedged account (ADR 0028).
    PositionSide,
}

/// Why a trigger was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerCancelReason {
    /// A [`TriggerCommand::Cancel`].
    Requested,
    /// Its account went into liquidation.
    Liquidation,
    /// A reduce-only trigger that would not reduce the position: it
    /// fired with the position flat or on its side, or an input changed
    /// the position and left it so.
    ReduceOnly,
    /// Another trigger of its OCO group fired.
    Oco,
    /// Its instrument expired.
    Expired,
    /// It fired while its session was not open: no child is placed.
    SessionClosed,
}

/// A trigger output: [`crate::venue::VenueOutput::Trigger`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerEvent {
    /// A trigger rests with `id`.
    Accepted {
        /// Its id.
        id: TriggerId,
        /// The trigger.
        trigger: PlaceTrigger,
    },
    /// A trigger fired; its child order follows.
    Fired {
        /// Its id.
        id: TriggerId,
        /// Its account.
        account: AccountId,
        /// The child order's client id.
        child: ClOrdId,
        /// The child's quantity: the trigger's, or for a reduce-only
        /// trigger at most the position it closes.
        qty: Lots,
    },
    /// A trigger was cancelled.
    Cancelled {
        /// Its id.
        id: TriggerId,
        /// Its account.
        account: AccountId,
        /// Why.
        reason: TriggerCancelReason,
    },
    /// A trigger command was refused; nothing changed.
    Rejected {
        /// The command's account.
        account: AccountId,
        /// The command's client id.
        cl_ord_id: ClOrdId,
        /// Why.
        reason: TriggerReject,
    },
    /// A crossed trigger was past the input's cascade cap: it fires first
    /// at the next input.
    Deferred {
        /// Its id.
        id: TriggerId,
    },
}

/// What the cascade needs from the venue.
pub trait TriggerHost {
    /// The account's signed position in lots, or its leg's when one is
    /// named (ADR 0028).
    fn position(
        &self,
        account: AccountId,
        instrument: InstrumentId,
        leg: Option<PositionSide>,
    ) -> i64;
    /// The tick of `instrument`, `None` if it is not listed.
    fn tick(&self, instrument: InstrumentId) -> Option<Decimal>;
    /// True if `instrument` is `Active`: a trigger on any other is not
    /// evaluated and stays resting.
    fn active(&self, instrument: InstrumentId) -> bool;
    /// True if `owner` may still trade for `account`: always for an agent;
    /// for a session, while it is open for the account.
    fn session_open(&self, owner: Owner, account: AccountId) -> bool;
    /// The value of a `Mark` or `Index` source that this input produced,
    /// `None` when the input produced none.
    fn value(&self, source: TriggerSource, instrument: InstrumentId) -> Option<Decimal>;
    /// Records one trigger output.
    fn emit(&mut self, event: TriggerEvent);
    /// Submits a child order and returns its trades, `(instrument, price)`
    /// in output order.
    ///
    /// # Errors
    ///
    /// A failure of the step (the run stops), including a child output that
    /// ends the run.
    fn execute(&mut self, order: NewOrder) -> Result<Vec<(InstrumentId, Ticks)>, String>;
}

/// The venue's trigger table: canonical encoding, restorable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Triggers {
    /// The last id given.
    last: u64,
    /// The open triggers.
    open: BTreeMap<TriggerId, PlaceTrigger>,
    /// Open triggers crossed past a cascade cap, fired first next input.
    deferred: BTreeSet<TriggerId>,
}

impl Triggers {
    /// True if no trigger was ever placed: such a table encodes to no
    /// bytes and costs no evaluation.
    #[must_use]
    pub fn is_pristine(&self) -> bool {
        self.last == 0
    }

    /// True if no trigger is open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// The open triggers, by id.
    pub fn open(&self) -> impl Iterator<Item = (TriggerId, &PlaceTrigger)> {
        self.open.iter().map(|(id, p)| (*id, p))
    }

    /// The deferred triggers, by id.
    pub fn deferred(&self) -> impl Iterator<Item = TriggerId> + '_ {
        self.deferred.iter().copied()
    }

    /// An open trigger of `account` with `cl_ord_id`, of any owner.
    fn find(&self, account: AccountId, cl_ord_id: ClOrdId) -> Option<TriggerId> {
        self.open
            .iter()
            .find(|(_, p)| p.account == account && p.cl_ord_id == cl_ord_id)
            .map(|(id, _)| *id)
    }

    /// `owner`'s open trigger of `account` with `cl_ord_id`.
    fn owned(&self, owner: Owner, account: AccountId, cl_ord_id: ClOrdId) -> Option<TriggerId> {
        self.open
            .iter()
            .find(|(_, p)| p.owner == owner && p.account == account && p.cl_ord_id == cl_ord_id)
            .map(|(id, _)| *id)
    }

    /// True if `owner` has an open trigger with `cl_ord_id`.
    pub(crate) fn owns(&self, owner: Owner, cl_ord_id: ClOrdId) -> bool {
        self.open
            .values()
            .any(|p| p.owner == owner && p.cl_ord_id == cl_ord_id)
    }

    /// Applies a command (`refused` is the first refusal of the venue's own
    /// checks: the session, the account, the instrument, the price fit and
    /// the owner's used client ids). A cancel by another owner of the
    /// account is `NotOwner`, as an order's.
    pub fn command(
        &mut self,
        command: &TriggerCommand,
        refused: Option<TriggerReject>,
    ) -> TriggerEvent {
        let account = command.account();
        let cl_ord_id = command.cl_ord_id();
        let rejected = |reason| TriggerEvent::Rejected {
            account,
            cl_ord_id,
            reason,
        };
        if let Some(reason) = refused {
            return rejected(reason);
        }
        match command {
            TriggerCommand::Place(p) => {
                let zero_limit =
                    matches!(p.child, TriggerChild::Limit { price, .. } if price.0 == 0);
                if p.qty.0 == 0 || p.level.0 == 0 || zero_limit {
                    return rejected(TriggerReject::Invalid);
                }
                if self.owns(p.owner, cl_ord_id) {
                    return rejected(TriggerReject::DuplicateClOrdId);
                }
                self.last += 1;
                let id = TriggerId(self.last);
                self.open.insert(id, *p);
                TriggerEvent::Accepted { id, trigger: *p }
            }
            TriggerCommand::Cancel(c) => match self.owned(c.owner, account, cl_ord_id) {
                None if self.find(account, cl_ord_id).is_some() => {
                    rejected(TriggerReject::NotOwner)
                }
                Some(id) => {
                    self.remove(id);
                    TriggerEvent::Cancelled {
                        id,
                        account,
                        reason: TriggerCancelReason::Requested,
                    }
                }
                None => rejected(TriggerReject::UnknownTrigger),
            },
        }
    }

    fn remove(&mut self, id: TriggerId) -> Option<PlaceTrigger> {
        self.deferred.remove(&id);
        self.open.remove(&id)
    }

    /// Cancels every open trigger of `account`, in id order.
    pub fn cancel_account(
        &mut self,
        account: AccountId,
        reason: TriggerCancelReason,
    ) -> Vec<TriggerEvent> {
        self.cancel_account_where(account, reason, |_| true)
    }

    /// As [`Self::cancel_account`], keeping the triggers whose child only
    /// reduces a position (QA N33).
    pub fn cancel_account_but_reduce_only(
        &mut self,
        account: AccountId,
        reason: TriggerCancelReason,
    ) -> Vec<TriggerEvent> {
        self.cancel_account_where(account, reason, |p| !p.only_reduces())
    }

    fn cancel_account_where(
        &mut self,
        account: AccountId,
        reason: TriggerCancelReason,
        cancels: impl Fn(&PlaceTrigger) -> bool,
    ) -> Vec<TriggerEvent> {
        let ids: Vec<TriggerId> = self
            .open
            .iter()
            .filter(|(_, p)| p.account == account && cancels(p))
            .map(|(id, _)| *id)
            .collect();
        ids.into_iter()
            .filter_map(|id| {
                self.remove(id).map(|_| TriggerEvent::Cancelled {
                    id,
                    account,
                    reason,
                })
            })
            .collect()
    }

    /// Cancels every open trigger of `owner`, in id order (a session's at
    /// its close, XM8-15b).
    pub fn cancel_owner(&mut self, owner: Owner, reason: TriggerCancelReason) -> Vec<TriggerEvent> {
        let ids: Vec<(TriggerId, AccountId)> = self
            .open
            .iter()
            .filter(|(_, p)| p.owner == owner)
            .map(|(id, p)| (*id, p.account))
            .collect();
        ids.into_iter()
            .filter_map(|(id, account)| {
                self.remove(id).map(|_| TriggerEvent::Cancelled {
                    id,
                    account,
                    reason,
                })
            })
            .collect()
    }

    /// Cancels the open triggers `select` picks, in id order (a mass
    /// cancel, issue #22).
    pub fn cancel_where(
        &mut self,
        select: impl Fn(&PlaceTrigger) -> bool,
        reason: TriggerCancelReason,
    ) -> Vec<TriggerEvent> {
        let ids: Vec<(TriggerId, AccountId)> = self
            .open
            .iter()
            .filter(|(_, p)| select(p))
            .map(|(id, p)| (*id, p.account))
            .collect();
        ids.into_iter()
            .filter_map(|(id, account)| {
                self.remove(id).map(|_| TriggerEvent::Cancelled {
                    id,
                    account,
                    reason,
                })
            })
            .collect()
    }

    /// Cancels every open trigger on `instrument`, in id order.
    pub fn cancel_instrument(
        &mut self,
        instrument: InstrumentId,
        reason: TriggerCancelReason,
    ) -> Vec<TriggerEvent> {
        let ids: Vec<(TriggerId, AccountId)> = self
            .open
            .iter()
            .filter(|(_, p)| p.instrument == instrument)
            .map(|(id, p)| (*id, p.account))
            .collect();
        ids.into_iter()
            .filter_map(|(id, account)| {
                self.remove(id).map(|_| TriggerEvent::Cancelled {
                    id,
                    account,
                    reason,
                })
            })
            .collect()
    }

    /// The open, not yet queued triggers crossed by the values in hand,
    /// in firing order: by source, instrument, op (at or above before at
    /// or below), crossing order (the lower level first at or above, the
    /// higher first at or below), then id. A trigger on an instrument that
    /// is not `Active` is not evaluated. `Last` compares in ticks: at or
    /// above against the input's highest trade price, at or below against
    /// its lowest. `Mark` and `Index` compare prices; a level whose price
    /// does not fit is never crossed.
    fn crossed(
        &self,
        host: &dyn TriggerHost,
        range: &BTreeMap<InstrumentId, (Ticks, Ticks)>,
        only_last: Option<&BTreeSet<InstrumentId>>,
        queued: &BTreeSet<TriggerId>,
    ) -> Vec<TriggerId> {
        let mut hit: Vec<(u8, InstrumentId, u8, u128, TriggerId)> = Vec::new();
        for (id, p) in &self.open {
            if queued.contains(id) || self.deferred.contains(id) {
                continue;
            }
            if let Some(only) = only_last
                && (p.source != TriggerSource::Last || !only.contains(&p.instrument))
            {
                continue;
            }
            if !host.active(p.instrument) {
                continue;
            }
            let crossed = match p.source {
                TriggerSource::Last => range.get(&p.instrument).map(|(low, high)| match p.op {
                    TriggerOp::AtOrAbove => *high >= p.level,
                    TriggerOp::AtOrBelow => *low <= p.level,
                }),
                source => level_price(host, p).and_then(|level| {
                    host.value(source, p.instrument).map(|v| match p.op {
                        TriggerOp::AtOrAbove => v >= level,
                        TriggerOp::AtOrBelow => v <= level,
                    })
                }),
            };
            if crossed != Some(true) {
                continue;
            }
            let source = match p.source {
                TriggerSource::Mark => 0,
                TriggerSource::Last => 1,
                TriggerSource::Index => 2,
            };
            let (op, order) = match p.op {
                TriggerOp::AtOrAbove => (0, p.level.0),
                TriggerOp::AtOrBelow => (1, u128::MAX - p.level.0),
            };
            hit.push((source, p.instrument, op, order, *id));
        }
        hit.sort_unstable();
        hit.into_iter().map(|h| h.4).collect()
    }

    /// The evaluation of one input (its fixed point): the deferred
    /// triggers first, in id order, then those crossed by the input's
    /// values, then the cascade of the children's trades. `trades` are the
    /// input's own trades, `(instrument, price)` in output order. At most
    /// `cap` triggers fire; the crossed rest are deferred. A deferred
    /// trigger whose instrument is no longer `Active` stays deferred.
    ///
    /// # Errors
    ///
    /// A failure of a child's submission; the cascade stops there.
    pub fn evaluate(
        &mut self,
        host: &mut dyn TriggerHost,
        trades: &[(InstrumentId, Ticks)],
        cap: u32,
    ) -> Result<(), String> {
        if self.open.is_empty() {
            return Ok(());
        }
        let mut range: BTreeMap<InstrumentId, (Ticks, Ticks)> = BTreeMap::new();
        for (i, p) in trades {
            widen(&mut range, *i, *p);
        }
        let mut queue: Vec<TriggerId> = Vec::new();
        let mut kept: BTreeSet<TriggerId> = BTreeSet::new();
        for id in std::mem::take(&mut self.deferred) {
            match self.open.get(&id) {
                Some(p) if host.active(p.instrument) => queue.push(id),
                Some(_) => {
                    kept.insert(id);
                }
                None => {}
            }
        }
        let mut queued: BTreeSet<TriggerId> = queue.iter().copied().collect();
        // A deferred trigger kept for a halt is not crossed again.
        queued.extend(kept.iter().copied());
        self.deferred = kept;
        let fresh = self.crossed(&*host, &range, None, &queued);
        queued.extend(fresh.iter().copied());
        queue.extend(fresh);
        let mut fired = 0_u32;
        let mut next = 0_usize;
        while let Some(&id) = queue.get(next) {
            next += 1;
            if !self.open.contains_key(&id) {
                // Cancelled earlier in this cascade (OCO).
                continue;
            }
            if fired >= cap {
                for &rest in &queue[next - 1..] {
                    if self.open.contains_key(&rest) && self.deferred.insert(rest) {
                        host.emit(TriggerEvent::Deferred { id: rest });
                    }
                }
                break;
            }
            let Some(p) = self.remove(id) else { continue };
            let cancelled = |reason| TriggerEvent::Cancelled {
                id,
                account: p.account,
                reason,
            };
            if !host.session_open(p.owner, p.account) {
                host.emit(cancelled(TriggerCancelReason::SessionClosed));
                continue;
            }
            let qty = if p.only_reduces() {
                match closable(host.position(p.account, p.instrument, p.leg), p.side, p.qty) {
                    Some(q) => q,
                    None => {
                        host.emit(cancelled(TriggerCancelReason::ReduceOnly));
                        continue;
                    }
                }
            } else {
                p.qty
            };
            fired += 1;
            host.emit(TriggerEvent::Fired {
                id,
                account: p.account,
                child: p.cl_ord_id,
                qty,
            });
            if let Some(group) = p.oco {
                let siblings: Vec<TriggerId> = self
                    .open
                    .iter()
                    .filter(|(_, q)| {
                        q.account == p.account && q.owner == p.owner && q.oco == Some(group)
                    })
                    .map(|(sid, _)| *sid)
                    .collect();
                for sid in siblings {
                    self.remove(sid);
                    host.emit(TriggerEvent::Cancelled {
                        id: sid,
                        account: p.account,
                        reason: TriggerCancelReason::Oco,
                    });
                }
            }
            let child = NewOrder {
                flags: OrderFlags {
                    leg: p.leg,
                    ..OrderFlags::NONE
                },
                owner: p.owner,
                account: p.account,
                cl_ord_id: p.cl_ord_id,
                instrument: p.instrument,
                side: p.side,
                qty,
                kind: match p.child {
                    TriggerChild::Market => OrderKind::Market,
                    TriggerChild::Limit { price, tif } => OrderKind::Limit { price, tif },
                },
            };
            let traded = host.execute(child)?;
            if traded.is_empty() {
                continue;
            }
            let mut touched = BTreeSet::new();
            for (i, price) in traded {
                widen(&mut range, i, price);
                touched.insert(i);
            }
            let more = self.crossed(&*host, &range, Some(&touched), &queued);
            queued.extend(more.iter().copied());
            queue.extend(more);
        }
        Ok(())
    }

    /// The canonical `xenc` encoding of the table: no bytes for a table
    /// that never held a trigger.
    ///
    /// # Errors
    ///
    /// An [`XencError`] if a value does not encode.
    pub fn to_bytes(&self) -> Result<Vec<u8>, XencError> {
        let mut out = Vec::new();
        if self.is_pristine() {
            return Ok(out);
        }
        self.last.encode(&mut out)?;
        u64::try_from(self.open.len())
            .map_err(|_| XencError::Invalid {
                what: "trigger count",
            })?
            .encode(&mut out)?;
        for (id, p) in &self.open {
            id.0.encode(&mut out)?;
            encode_place(p, &mut out)?;
            self.deferred.contains(id).encode(&mut out)?;
        }
        Ok(out)
    }

    /// The table of [`Self::to_bytes`].
    ///
    /// # Errors
    ///
    /// An [`XencError`] for bytes that are not a canonical table.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, XencError> {
        let mut table = Self::default();
        if bytes.is_empty() {
            return Ok(table);
        }
        let mut d = Decoder::new(bytes);
        table.last = u64::decode(&mut d)?;
        if table.last == 0 {
            return Err(XencError::Invalid {
                what: "a pristine trigger table with bytes",
            });
        }
        let n = u64::decode(&mut d)?;
        let mut previous = 0;
        for _ in 0..n {
            let id = u64::decode(&mut d)?;
            if id <= previous || id > table.last {
                return Err(XencError::Invalid { what: "trigger id" });
            }
            previous = id;
            let p = decode_place(&mut d)?;
            table.open.insert(TriggerId(id), p);
            if bool::decode(&mut d)? {
                table.deferred.insert(TriggerId(id));
            }
        }
        d.finish()?;
        Ok(table)
    }
}

/// Widens the low and high trade prices of `instrument` by `price`.
fn widen(
    range: &mut BTreeMap<InstrumentId, (Ticks, Ticks)>,
    instrument: InstrumentId,
    price: Ticks,
) {
    range
        .entry(instrument)
        .and_modify(|(low, high)| {
            *low = (*low).min(price);
            *high = (*high).max(price);
        })
        .or_insert((price, price));
}

/// The price of `p`'s level, `None` when the instrument is not listed or
/// the price does not fit.
fn level_price(host: &dyn TriggerHost, p: &PlaceTrigger) -> Option<Decimal> {
    price_of(p.level, host.tick(p.instrument)?)
}

/// `ticks * tick`, `None` when it does not fit a `Decimal`.
#[must_use]
pub fn price_of(ticks: Ticks, tick: Decimal) -> Option<Decimal> {
    use rust_decimal::prelude::FromPrimitive;
    Decimal::from_u128(ticks.0)?.checked_mul(tick)
}

/// The quantity a reduce-only `side` order of `qty` may send against the
/// position `q`: `qty` clipped to the position it closes, or `None` when
/// the position is flat or on the same side.
#[must_use]
pub fn closable(q: i64, side: Side, qty: Lots) -> Option<Lots> {
    let open = match side {
        Side::Buy if q < 0 => q.unsigned_abs(),
        Side::Sell if q > 0 => q.unsigned_abs(),
        _ => return None,
    };
    Some(Lots(qty.0.min(open)))
}

/// True if a `side` order of `qty` only reduces the position `q`.
#[must_use]
pub fn reduces(q: i64, side: Side, qty: Lots) -> bool {
    let qty = i128::from(qty.0);
    match side {
        Side::Buy => q < 0 && qty <= -i128::from(q),
        Side::Sell => q > 0 && qty <= i128::from(q),
    }
}

fn tag(out: &mut Vec<u8>, t: u8) -> Result<(), XencError> {
    t.encode(out)
}

/// The `xenc` encoding of an owner, as the input tape's.
///
/// # Errors
///
/// An [`XencError`] if a value does not encode.
pub fn encode_owner(o: Owner, out: &mut Vec<u8>) -> Result<(), XencError> {
    match o {
        Owner::Agent(a) => {
            tag(out, 0)?;
            a.encode(out)
        }
        Owner::Session(s) => {
            tag(out, 1)?;
            s.encode(out)
        }
        Owner::Liquidation => tag(out, 2),
    }
}

/// An owner of [`encode_owner`].
///
/// # Errors
///
/// An [`XencError`] for a bad tag.
pub fn decode_owner(d: &mut Decoder<'_>) -> Result<Owner, XencError> {
    match u8::decode(d)? {
        0 => Ok(Owner::Agent(AgentId::decode(d)?)),
        1 => Ok(Owner::Session(SessionId::decode(d)?)),
        2 => Ok(Owner::Liquidation),
        _ => Err(XencError::Invalid { what: "owner" }),
    }
}

const fn tif_tag(t: Tif) -> u8 {
    match t {
        Tif::Gtc => 0,
        Tif::Ioc => 1,
        Tif::Fok => 2,
    }
}

/// The `xenc` encoding of a trigger, as the input tape's.
///
/// # Errors
///
/// An [`XencError`] if a value does not encode.
pub fn encode_place(p: &PlaceTrigger, out: &mut Vec<u8>) -> Result<(), XencError> {
    encode_owner(p.owner, out)?;
    p.account.encode(out)?;
    p.cl_ord_id.encode(out)?;
    p.instrument.encode(out)?;
    tag(out, matches!(p.side, Side::Sell).into())?;
    p.qty.encode(out)?;
    tag(
        out,
        match p.source {
            TriggerSource::Mark => 0,
            TriggerSource::Last => 1,
            TriggerSource::Index => 2,
        },
    )?;
    tag(
        out,
        match p.op {
            TriggerOp::AtOrAbove => 0,
            TriggerOp::AtOrBelow => 1,
        },
    )?;
    p.level.encode(out)?;
    match p.child {
        TriggerChild::Market => tag(out, 0)?,
        TriggerChild::Limit { price, tif } => {
            tag(out, 1)?;
            price.encode(out)?;
            tag(out, tif_tag(tif))?;
        }
    }
    // One byte: bit 0 reduce only, as the flag was before ADR 0028, then
    // the leg as in the bits of an order's flags.
    tag(out, p.flags().bits() >> 1)?;
    match p.oco {
        None => tag(out, 0),
        Some(g) => {
            tag(out, 1)?;
            g.encode(out)
        }
    }
}

/// A trigger of [`encode_place`].
///
/// # Errors
///
/// An [`XencError`] for bytes that are not a canonical trigger.
pub fn decode_place(d: &mut Decoder<'_>) -> Result<PlaceTrigger, XencError> {
    let bad = |what| XencError::Invalid { what };
    let mut p = PlaceTrigger {
        owner: decode_owner(d)?,
        account: AccountId::decode(d)?,
        cl_ord_id: ClOrdId::decode(d)?,
        instrument: InstrumentId::decode(d)?,
        side: match u8::decode(d)? {
            0 => Side::Buy,
            1 => Side::Sell,
            _ => return Err(bad("side")),
        },
        qty: Lots::decode(d)?,
        source: match u8::decode(d)? {
            0 => TriggerSource::Mark,
            1 => TriggerSource::Last,
            2 => TriggerSource::Index,
            _ => return Err(bad("trigger source")),
        },
        op: match u8::decode(d)? {
            0 => TriggerOp::AtOrAbove,
            1 => TriggerOp::AtOrBelow,
            _ => return Err(bad("trigger op")),
        },
        level: Ticks::decode(d)?,
        child: match u8::decode(d)? {
            0 => TriggerChild::Market,
            1 => TriggerChild::Limit {
                price: Ticks::decode(d)?,
                tif: match u8::decode(d)? {
                    0 => Tif::Gtc,
                    1 => Tif::Ioc,
                    2 => Tif::Fok,
                    _ => return Err(bad("tif")),
                },
            },
            _ => return Err(bad("trigger child")),
        },
        reduce_only: false,
        oco: None,
        leg: None,
    };
    let flags = u8::decode(d)?
        .checked_mul(2)
        .and_then(OrderFlags::from_bits)
        .ok_or_else(|| bad("trigger flags"))?;
    (p.reduce_only, p.leg) = (flags.reduce_only, flags.leg);
    p.oco = match u8::decode(d)? {
        0 => None,
        1 => Some(u64::decode(d)?),
        _ => return Err(bad("oco")),
    };
    Ok(p)
}

/// The `xenc` encoding of a trigger command, as the input tape's body
/// after its tag.
///
/// # Errors
///
/// An [`XencError`] if a value does not encode.
pub fn encode_command(c: &TriggerCommand, out: &mut Vec<u8>) -> Result<(), XencError> {
    match c {
        TriggerCommand::Place(p) => {
            tag(out, 0)?;
            encode_place(p, out)
        }
        TriggerCommand::Cancel(c) => {
            tag(out, 1)?;
            encode_owner(c.owner, out)?;
            c.account.encode(out)?;
            c.cl_ord_id.encode(out)
        }
    }
}

/// A command of [`encode_command`].
///
/// # Errors
///
/// An [`XencError`] for bytes that are not a canonical command.
pub fn decode_command(d: &mut Decoder<'_>) -> Result<TriggerCommand, XencError> {
    match u8::decode(d)? {
        0 => Ok(TriggerCommand::Place(decode_place(d)?)),
        1 => Ok(TriggerCommand::Cancel(CancelTrigger {
            owner: decode_owner(d)?,
            account: AccountId::decode(d)?,
            cl_ord_id: ClOrdId::decode(d)?,
        })),
        _ => Err(XencError::Invalid {
            what: "trigger command",
        }),
    }
}

#[cfg(test)]
#[path = "triggers_tests.rs"]
mod tests;
