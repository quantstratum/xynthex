//! [`Venue::checkpoint`] and [`Venue::restore`] (XM9 M2; `docs/design/checkpoint.md`).

use super::{GridState, Venue};
use crate::checkpoint::codec::{Ck, R};
use crate::checkpoint::{
    BookSection, Checkpoint, CheckpointError, CheckpointHeader, KIND_BOOK, KIND_FUNDING, KIND_GATE,
    KIND_GRID, KIND_LEDGER, KIND_ORDERS, KIND_REFERENCE, KIND_SESSIONS, KIND_SLOTS, KIND_TRIGGERS,
    KIND_VENUE, RestoreError, SCHEMA_BANKRUPT, SCHEMA_HEDGE, SCHEMA_ORDER_FLAGS, SegmentMeta,
    refuse, section,
};
use crate::liquidation::BankruptClock;
use crate::orders::{OrderEntry, OrderFlags, Owner, UsedIds};
use crate::router::{Book, BookOrder, Iceberg, InstrumentStatus, user_id};
use crate::sessions::Sessions;
use crate::triggers::Triggers;
use orderbook_rs::STPMode;
use std::collections::{BTreeMap, BTreeSet};
use xynthex_types::xenc::Decoder;
use xynthex_types::{AccountId, Decimal, InstrumentId, OrderId, Seq, Ticks, ValidatedSpec};

/// The venue's own scalars and small maps.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Scalars {
    applied: Seq,
    fundamental: Option<Decimal>,
    marks: BTreeMap<InstrumentId, Decimal>,
    in_liquidation: BTreeSet<AccountId>,
    liquidation_orders: u64,
    earmarks: BTreeMap<AccountId, i128>,
}

crate::checkpoint::codec::ck_struct!(Scalars {
    applied,
    fundamental,
    marks,
    in_liquidation,
    liquidation_orders,
    earmarks
});

/// The order table and the exchange's counters.
struct Orders {
    live: BTreeMap<OrderId, OrderEntry>,
    cl_ord_ids: BTreeMap<Owner, UsedIds>,
    last_order_id: u64,
    last_trade_id: u64,
}

crate::checkpoint::codec::ck_struct!(Orders {
    live,
    cl_ord_ids,
    last_order_id,
    last_trade_id
});

/// One router slot: spec, status, collar, STP mode and whether its book
/// was released.
type Slot = (ValidatedSpec, InstrumentStatus, Ticks, STPMode, bool);

fn put<T: Ck>(kind: u16, value: &T, out: &mut Vec<(u16, Vec<u8>)>) -> R<()> {
    out.push((kind, crate::checkpoint::codec::bytes_of(value)?));
    Ok(())
}

impl Venue {
    /// The venue's checkpoint at an instant boundary, under the host's
    /// `meta` (`docs/design/checkpoint.md`). The venue is only read.
    ///
    /// # Errors
    ///
    /// [`CheckpointError::MidInstant`] inside an instant (accounts due at
    /// 2.8 not yet liquidated at 2.9, an admission in flight), and the
    /// encoding errors.
    pub fn checkpoint(&self, meta: SegmentMeta) -> Result<Checkpoint, CheckpointError> {
        if !self.due.is_empty() {
            return Err(CheckpointError::MidInstant("accounts due at 2.9"));
        }
        if self.exchange.exchange().admission().in_flight() {
            return Err(CheckpointError::MidInstant("an admission in flight"));
        }
        // Every field, named: a new one breaks the build here until it is
        // classed (`docs/design/checkpoint.md` 1). Configuration (class C)
        // is ignored; `due` is empty (checked above).
        let Self {
            applied,
            exchange: _,
            refs: _,
            funding: _,
            margin: _,
            decimals: _,
            accounts: _,
            fundamental,
            marks,
            grid: _,
            state: _,
            liquidation: _,
            in_liquidation,
            due: _,
            liquidation_orders,
            earmarks,
            bankrupt,
            adl_max_shift: _,
            sessions: _,
            triggers: _,
            trigger_cap: _,
            carried: _,
            carried_legs: _,
            carry_settled: _,
        } = self;
        let mut out = Vec::new();
        let scalars = Scalars {
            applied: *applied,
            fundamental: *fundamental,
            marks: marks.clone(),
            in_liquidation: in_liquidation.clone(),
            liquidation_orders: *liquidation_orders,
            earmarks: earmarks.clone(),
        };
        let mut venue = crate::checkpoint::codec::bytes_of(&scalars)?;
        // Schema 4 (ADR 0014 section 5.1): a state with none keeps its bytes.
        if !bankrupt.is_empty() {
            bankrupt.put(&mut venue)?;
        }
        out.push((KIND_VENUE, venue));
        put(KIND_GRID, &self.state, &mut out)?;
        put(KIND_SESSIONS, &self.sessions, &mut out)?;
        out.push((KIND_TRIGGERS, self.triggers.to_bytes()?));
        let exchange = self.exchange.exchange();
        let table = exchange.table();
        let orders = Orders {
            live: table.iter().map(|e| (e.id, *e)).collect(),
            cl_ord_ids: table.used_ids().clone(),
            last_order_id: table.last_order_id(),
            last_trade_id: exchange.last_trade_id(),
        };
        // Schema 2: the flags of the live orders that have any, after the
        // table; none, and the section keeps its schema 1 bytes.
        let flags: BTreeMap<OrderId, OrderFlags> = table
            .iter()
            .filter(|e| !e.flags.is_none())
            .map(|e| (e.id, e.flags))
            .collect();
        let mut body = crate::checkpoint::codec::bytes_of(&orders)?;
        // Schemas 3 (ADR 0028) and 4 always list them, none included.
        let hedged = !self.exchange.ledger().hedged().is_empty();
        let schema = if !bankrupt.is_empty() || hedged {
            flags.put(&mut body)?;
            if bankrupt.is_empty() {
                SCHEMA_HEDGE
            } else {
                SCHEMA_BANKRUPT
            }
        } else if flags.is_empty() {
            1
        } else {
            flags.put(&mut body)?;
            SCHEMA_ORDER_FLAGS
        };
        out.push((KIND_ORDERS, body));
        let router = exchange.router();
        let slots: Vec<Slot> = router
            .slots()
            .map(|s| {
                (
                    s.spec.clone(),
                    s.status,
                    s.collar_ticks,
                    s.stp,
                    matches!(s.book, Book::Released(_)),
                )
            })
            .collect();
        put(KIND_SLOTS, &slots, &mut out)?;
        for slot in router.slots() {
            if matches!(slot.book, Book::Released(_)) {
                continue;
            }
            let instrument = slot.spec.spec().id;
            let orders = slot.book.queue().map_err(|reason| CheckpointError::Book {
                instrument: instrument.get(),
                reason,
            })?;
            if orders.is_empty() {
                continue;
            }
            put(KIND_BOOK, &BookSection { instrument, orders }, &mut out)?;
        }
        let mut ledger = Vec::new();
        self.exchange
            .ledger()
            .put_state(&mut ledger, schema >= SCHEMA_HEDGE)?;
        out.push((KIND_LEDGER, ledger));
        let mut refs = Vec::new();
        self.refs.put_state(&mut refs)?;
        out.push((KIND_REFERENCE, refs));
        let mut funding = Vec::new();
        self.funding.put_state(&mut funding)?;
        out.push((KIND_FUNDING, funding));
        let mut gate = Vec::new();
        exchange.admission().put_state(&mut gate)?;
        out.push((KIND_GATE, gate));
        Ok(Checkpoint::new(
            CheckpointHeader {
                schema,
                world: meta.world,
                segment: meta.segment,
                t_end: meta.t_end,
                applied: self.applied,
                parent: meta.parent,
                input_hash: meta.input_hash,
                output_hash: meta.output_hash,
                fingerprint: meta.fingerprint,
            },
            out,
        ))
    }

    /// The venue of `checkpoint` (`docs/design/checkpoint.md`). `self` is a
    /// venue freshly built from the run's configuration, as the genesis
    /// venue was (the class C parts), with nothing applied and nothing
    /// listed; its endowment, if any, is overwritten. Every class A part
    /// is installed, the books are rebuilt in priority order, every class
    /// B cache starts empty and rebuilds at its first use, and the
    /// invariants are checked. The book clock is the host's: it must be
    /// at `t_end` before the next input, as the driver sets it.
    ///
    /// # Errors
    ///
    /// [`RestoreError`]; nothing is returned on a failure.
    pub fn restore(mut self, checkpoint: &Checkpoint) -> Result<Self, RestoreError> {
        if self.applied != Seq(0) || self.state.is_some() || self.fundamental.is_some() {
            return Err(RestoreError::NotFresh("the venue has applied an input"));
        }
        if !self.exchange.exchange().router().is_empty()
            || !self.exchange.exchange().table().is_empty()
        {
            return Err(RestoreError::NotFresh(
                "the venue has listed or rests orders",
            ));
        }
        let mut books: Vec<BookSection> = Vec::new();
        for (kind, body) in checkpoint.sections() {
            let kind = *kind;
            match kind {
                KIND_VENUE => {
                    let timed = checkpoint.header.schema >= SCHEMA_BANKRUPT;
                    let (s, bankrupt): (Scalars, BTreeMap<AccountId, BankruptClock>) =
                        section(kind, body, |d: &mut Decoder<'_>| {
                            let s = Scalars::get(d)?;
                            let bankrupt = if timed { Ck::get(d)? } else { BTreeMap::new() };
                            Ok((s, bankrupt))
                        })?;
                    if timed && bankrupt.is_empty() {
                        return Err(refuse(kind, "schema 4 with no timed shortfall"));
                    }
                    // The clocks are of a run with the bound: one without it
                    // would drop them in silence.
                    let waits = self.liquidation.is_some_and(|l| l.bankrupt_wait.is_some());
                    if timed && !waits {
                        return Err(refuse(kind, "timed shortfalls without liq.bankrupt_wait"));
                    }
                    self.bankrupt = bankrupt;
                    if s.applied != checkpoint.header.applied {
                        return Err(refuse(kind, "applied differs from the header's"));
                    }
                    self.applied = s.applied;
                    self.fundamental = s.fundamental;
                    self.marks = s.marks;
                    self.in_liquidation = s.in_liquidation;
                    self.liquidation_orders = s.liquidation_orders;
                    self.earmarks = s.earmarks;
                }
                KIND_GRID => {
                    let state: Option<GridState> = section(kind, body, Ck::get)?;
                    if state.is_some() && self.grid.is_none() {
                        return Err(refuse(kind, "a grid state without grid parameters"));
                    }
                    self.state = state;
                }
                KIND_SESSIONS => {
                    let sessions: Sessions = section(kind, body, Sessions::get)?;
                    if !self
                        .sessions
                        .external_accounts()
                        .iter()
                        .all(|(acc, lim)| sessions.external_accounts().get(acc) == Some(lim))
                    {
                        return Err(refuse(kind, "external accounts"));
                    }
                    self.sessions = sessions;
                }
                KIND_TRIGGERS => {
                    self.triggers = Triggers::from_bytes(body)
                        .map_err(|source| RestoreError::Section { kind, source })?;
                }
                KIND_ORDERS => {
                    let flagged = checkpoint.header.schema >= SCHEMA_ORDER_FLAGS;
                    let (mut o, flags): (Orders, BTreeMap<OrderId, OrderFlags>) =
                        section(kind, body, |d: &mut Decoder<'_>| {
                            let o = Orders::get(d)?;
                            let flags = if flagged {
                                Ck::get(d)?
                            } else {
                                BTreeMap::new()
                            };
                            Ok((o, flags))
                        })?;
                    if o.live.iter().any(|(id, e)| *id != e.id) {
                        return Err(refuse(kind, "an order keyed by another id"));
                    }
                    // Schema 2 lists at least one flagged order, each live.
                    if checkpoint.header.schema == SCHEMA_ORDER_FLAGS && flags.is_empty() {
                        return Err(refuse(kind, "schema 2 with no flagged order"));
                    }
                    for (id, f) in flags {
                        let Some(entry) = o.live.get_mut(&id) else {
                            return Err(refuse(kind, "flags of an order that is not live"));
                        };
                        entry.flags = f;
                    }
                    self.exchange.exchange_mut().restore_table(
                        o.live,
                        o.cl_ord_ids,
                        o.last_order_id,
                        o.last_trade_id,
                    );
                }
                KIND_SLOTS => {
                    let slots: Vec<Slot> = section(kind, body, Ck::get)?;
                    let router = self.exchange.exchange_mut().router_mut();
                    for (spec, status, collar, stp, released) in slots {
                        router
                            .restore_slot(spec, status, collar, stp, released)
                            .map_err(RestoreError::Invariant)?;
                    }
                }
                KIND_BOOK => {
                    let book: BookSection = section(kind, body, BookSection::get)?;
                    if book.orders.is_empty() {
                        return Err(refuse(kind, "an empty book"));
                    }
                    if books
                        .last()
                        .is_some_and(|b| b.instrument >= book.instrument)
                    {
                        return Err(refuse(kind, "books out of instrument order"));
                    }
                    books.push(book);
                }
                KIND_LEDGER => {
                    section(kind, body, |d: &mut Decoder<'_>| {
                        self.exchange
                            .ledger_mut()
                            .get_state(d, checkpoint.header.schema >= SCHEMA_HEDGE)
                    })?;
                    if checkpoint.header.schema == SCHEMA_HEDGE
                        && self.exchange.ledger().hedged().is_empty()
                    {
                        return Err(refuse(kind, "schema 3 with no hedged account"));
                    }
                    let participants: Vec<AccountId> =
                        self.exchange.ledger().participants().collect();
                    // The views of 2.8 follow the configuration's order, and
                    // ascending ids once an account was opened in the run.
                    let mut declared = self.accounts.clone();
                    declared.sort_unstable();
                    if declared != participants {
                        self.accounts = participants;
                    }
                }
                KIND_REFERENCE => {
                    section(kind, body, |d: &mut Decoder<'_>| self.refs.get_state(d))?;
                }
                KIND_FUNDING => {
                    section(kind, body, |d: &mut Decoder<'_>| self.funding.get_state(d))?;
                }
                KIND_GATE => {
                    section(kind, body, |d: &mut Decoder<'_>| {
                        self.exchange.exchange_mut().admission_mut().get_state(d)
                    })?;
                }
                _ => return Err(refuse(kind, "an unknown section")),
            }
        }
        self.restore_books(&books)?;
        self.check_restored()?;
        Ok(self)
    }

    /// Rests every book's orders in priority order, each checked against
    /// its live order, then checks that every live order rests once.
    fn restore_books(&mut self, books: &[BookSection]) -> Result<(), RestoreError> {
        let mut rested = BTreeSet::new();
        for book in books {
            let instrument = book.instrument;
            let fail = |reason: String| RestoreError::Book {
                instrument: instrument.get(),
                reason,
            };
            for r in &book.orders {
                let entry = *self
                    .exchange
                    .exchange()
                    .table()
                    .get(r.id)
                    .ok_or_else(|| fail(format!("order {} is not live", r.id)))?;
                if entry.instrument != instrument
                    || entry.side != r.side
                    || entry.limit != r.price
                    || r.visible.0.checked_add(r.hidden.0) != Some(entry.leaves.0)
                    || (r.hidden.0 != 0
                        && !entry
                            .flags
                            .display
                            .is_some_and(|d| r.visible.0 > 0 && r.visible <= d))
                {
                    return Err(fail(format!("order {} differs from its entry", r.id)));
                }
                if !rested.insert(r.id) {
                    return Err(fail(format!("order {} rests twice", r.id)));
                }
                let order = BookOrder {
                    id: r.id,
                    side: r.side,
                    price: r.price,
                    qty: entry.leaves,
                    tif: entry.tif,
                    user: user_id(entry.account),
                    iceberg: entry
                        .flags
                        .display
                        .and_then(|display| Iceberg::resting(r.hidden, display)),
                };
                self.exchange
                    .exchange_mut()
                    .router_mut()
                    .restore_order(instrument, &order)
                    .map_err(fail)?;
            }
        }
        let live = self.exchange.exchange().table().len();
        if rested.len() != live {
            return Err(RestoreError::Invariant(format!(
                "{live} live orders but {} resting",
                rested.len()
            )));
        }
        Ok(())
    }

    /// The invariants of `docs/design/checkpoint.md` 4: the books equal the
    /// order table; every instrument the order table, the positions, the
    /// ledger, the triggers, the marks and the reference engine name is
    /// listed, with the ledger's spec equal to the listing's; no trade
    /// applied beyond the last issued; liquidations of known accounts; a
    /// consistent session table; and a ledger that sums to zero.
    fn check_restored(&self) -> Result<(), RestoreError> {
        let exchange = self.exchange.exchange();
        let router = exchange.router();
        for entry in exchange.table().iter() {
            let slot = router.slot(entry.instrument).ok_or_else(|| {
                RestoreError::Invariant(format!("order {} on an unlisted instrument", entry.id))
            })?;
            if slot.book.order(entry.id) != Some((entry.limit, entry.leaves)) {
                return Err(RestoreError::Invariant(format!(
                    "order {} does not rest as its entry",
                    entry.id
                )));
            }
        }
        let fail = |what: String| Err(RestoreError::Invariant(what));
        let listed = |id: InstrumentId| router.slot(id).is_some();
        let ledger = self.exchange.ledger();
        for (_, instrument) in ledger.positions().keys() {
            if !listed(*instrument) || ledger.instrument_spec(*instrument).is_none() {
                return fail(format!("a position on unlisted instrument {instrument}"));
            }
        }
        for (id, spec) in ledger.instrument_specs() {
            if router.slot(id).is_none_or(|slot| slot.spec != *spec) {
                return fail(format!("ledger instrument {id} differs from its listing"));
            }
        }
        if let Some(high) = ledger.applied_watermark()
            && high.0 > exchange.last_trade_id()
        {
            return fail(format!("trade {} applied but never issued", high.0));
        }
        for (id, place) in self.triggers.open() {
            if !listed(place.instrument) {
                return fail(format!("trigger {id:?} on an unlisted instrument"));
            }
        }
        if let Some(id) = self.marks.keys().copied().find(|id| !listed(*id)) {
            return fail(format!("a mark of unlisted instrument {id}"));
        }
        if let Some(id) = self.refs.instruments().find(|id| !listed(*id)) {
            return fail(format!("reference state of unlisted instrument {id}"));
        }
        let known = |a: &AccountId| self.accounts.contains(a) || self.sessions.is_external(*a);
        if !self.in_liquidation.iter().all(known)
            || !self.earmarks.keys().all(known)
            || !self.bankrupt.keys().all(known)
        {
            return fail("a liquidation of an unknown account".to_owned());
        }
        if !self.sessions.is_consistent() {
            return fail("session table".to_owned());
        }
        ledger
            .check_zero_sum()
            .map_err(|e| RestoreError::Invariant(e.to_string()))
    }
}
