//! The event queue and its order key (CORE 2.1).

use super::slot::{Slot, SystemStep};
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap};
use xynthex_types::SimTime;

/// The total order key `(t, class, sub, ins)` of a pending event.
///
/// The derived order compares the fields in that order. `ins` is unique, so
/// no two keys are equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OrderKey {
    /// Simulated time in nanoseconds.
    pub t: SimTime,
    /// Same-instant class, 0 to 4.
    pub class: u8,
    /// Sub-step within class 2, and 0 in every other class.
    pub sub: u8,
    /// Global insertion counter.
    pub ins: u64,
}

/// The `(t, class, sub)` part of a key: the position of an instant's row,
/// without the insertion counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position {
    /// Simulated time in nanoseconds.
    pub t: SimTime,
    /// Same-instant class.
    pub class: u8,
    /// Sub-step.
    pub sub: u8,
}

impl Position {
    /// The position of `slot` at `t`.
    #[must_use]
    pub const fn of(t: SimTime, slot: Slot) -> Self {
        Self {
            t,
            class: slot.class(),
            sub: slot.sub(),
        }
    }
}

impl OrderKey {
    /// The `(t, class, sub)` part of the key.
    #[must_use]
    pub const fn position(&self) -> Position {
        Position {
            t: self.t,
            class: self.class,
            sub: self.sub,
        }
    }

    /// The table row of the key. Keys are only built from a [`Slot`], so
    /// every key has one.
    #[must_use]
    pub fn slot(&self) -> Option<Slot> {
        Slot::from_key(self.class, self.sub)
    }
}

/// An event of classes 0 to 3: it becomes a core input (rule 6).
///
/// Classes 1 and 2 carry no payload. The work of a sub-step at `t` is
/// assembled when it is dispatched, from the state, by one owner and in
/// the CORE order (CORE 2.2 rule 5), so two requests for the same
/// `(t, slot)` can only join, never compete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreEvent<C, A> {
    /// Class 0.
    Control(C),
    /// Class 1.
    Fundamental,
    /// Class 2.
    System(SystemStep),
    /// Class 3.
    Arrival(A),
}

impl<C, A> CoreEvent<C, A> {
    /// The table row of the event.
    #[must_use]
    pub const fn slot(&self) -> Slot {
        match self {
            Self::Control(_) => Slot::Control,
            Self::Fundamental => Slot::Fundamental,
            Self::System(step) => Slot::System(*step),
            Self::Arrival(_) => Slot::Arrival,
        }
    }
}

/// A popped event: a core input, or a class 4 event for the agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dispatch<C, A, D> {
    /// Classes 0 to 3: goes to the core.
    Core {
        /// Its key.
        key: OrderKey,
        /// The event.
        event: CoreEvent<C, A>,
    },
    /// Class 4: goes to the agents and never reaches the core.
    Agent {
        /// Its key.
        key: OrderKey,
        /// The delivery, timer or wakeup.
        delivery: D,
    },
}

/// The result of reserving a class 1 or class 2 slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reservation {
    /// A new pending event, with a new `ins`.
    New(OrderKey),
    /// The slot was already pending at that `t`; the request joins it. No
    /// `ins` is consumed.
    Joined(OrderKey),
}

impl Reservation {
    /// The key of the pending event.
    #[must_use]
    pub const fn key(self) -> OrderKey {
        match self {
            Self::New(key) | Self::Joined(key) => key,
        }
    }
}

/// A rejected scheduling request. A rejected request changes nothing: not
/// the queue, not the insertion counter, not the watermark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ScheduleError {
    /// The event would sort before the last dispatched one (CORE 2.2
    /// rule 7: the same-instant order never runs backwards).
    #[error("{slot:?} at {t} sorts before the dispatched position {watermark:?} (CORE 2.2 rule 7)")]
    Backwards {
        /// Requested time.
        t: SimTime,
        /// Requested slot.
        slot: Slot,
        /// Position of the last dispatched event.
        watermark: Position,
    },
    /// The class 1 or class 2 slot at `t` has already been dispatched: a
    /// second input for the same sub-step would break CORE 2.2 rule 5.
    #[error("{slot:?} at {t} has already been dispatched (CORE 2.2 rule 5)")]
    AlreadyDispatched {
        /// Requested time.
        t: SimTime,
        /// Requested slot.
        slot: Slot,
    },
    /// The event is earlier than its earliest allowed time: an agent's
    /// command arrives at least 1 ns after its decision, and a timer is at
    /// `now` or later (CORE 2.2 rule 7, CORE 5.4).
    #[error("{slot:?} at {t} is earlier than its earliest time {earliest}")]
    TooSoon {
        /// Requested time.
        t: SimTime,
        /// Requested slot.
        slot: Slot,
        /// The earliest allowed time.
        earliest: SimTime,
    },
    /// `now + 1 ns` is past the last representable instant.
    #[error("no instant after {now}: simulated time is exhausted")]
    TimeExhausted {
        /// The current time.
        now: SimTime,
    },
    /// The insertion counter is exhausted.
    #[error("the insertion counter is exhausted")]
    InsExhausted,
    /// An external feed's release instant, `t` plus its latency, does not
    /// fit the clock: its own error, not a false
    /// `TimeExhausted`.
    #[error("external feed {feed}'s release after {t} does not fit the clock")]
    FeedOverflow {
        /// The feed.
        feed: u32,
        /// The input's time.
        t: SimTime,
    },
}

impl ScheduleError {
    /// The recorded form of the error, for the manifest's
    /// `AbortCause::Schedule { error }` (CORE 10.2): one tag byte, then the
    /// fields in order, a time as 8 bytes little endian and a slot as its
    /// `(class, sub)` bytes. Tags: 1 `Backwards` (t, slot, watermark t,
    /// class, sub), 2 `AlreadyDispatched` (t, slot), 3 `TooSoon` (t, slot,
    /// earliest), 4 `TimeExhausted` (now), 5 `InsExhausted`, 6 `FeedOverflow`
    /// (feed as 4 bytes little endian, t). Every error has one, so a run
    /// that ends on a rejection is always written.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        fn time(out: &mut Vec<u8>, t: SimTime) {
            out.extend_from_slice(&t.0.to_le_bytes());
        }
        fn slot(out: &mut Vec<u8>, slot: Slot) {
            out.extend_from_slice(&[slot.class(), slot.sub()]);
        }
        let mut out = Vec::with_capacity(21);
        match *self {
            Self::Backwards {
                t,
                slot: s,
                watermark,
            } => {
                out.push(1);
                time(&mut out, t);
                slot(&mut out, s);
                time(&mut out, watermark.t);
                out.extend_from_slice(&[watermark.class, watermark.sub]);
            }
            Self::AlreadyDispatched { t, slot: s } => {
                out.push(2);
                time(&mut out, t);
                slot(&mut out, s);
            }
            Self::TooSoon {
                t,
                slot: s,
                earliest,
            } => {
                out.push(3);
                time(&mut out, t);
                slot(&mut out, s);
                time(&mut out, earliest);
            }
            Self::TimeExhausted { now } => {
                out.push(4);
                time(&mut out, now);
            }
            Self::InsExhausted => out.push(5),
            Self::FeedOverflow { feed, t } => {
                out.push(6);
                out.extend_from_slice(&feed.to_le_bytes());
                time(&mut out, t);
            }
        }
        out
    }

    /// The error from its recorded form ([`Self::encode`]); `None` for bytes
    /// that are not one, trailing bytes included.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        fn time(b: &mut &[u8]) -> Option<SimTime> {
            let (head, rest) = b.split_first_chunk::<8>()?;
            *b = rest;
            Some(SimTime(u64::from_le_bytes(*head)))
        }
        fn pair(b: &mut &[u8]) -> Option<(u8, u8)> {
            let ([class, sub], rest) = b.split_first_chunk::<2>()?;
            *b = rest;
            Some((*class, *sub))
        }
        fn slot(b: &mut &[u8]) -> Option<Slot> {
            let (class, sub) = pair(b)?;
            Slot::from_key(class, sub)
        }
        let (&tag, mut b) = bytes.split_first()?;
        let error = match tag {
            1 => {
                let t = time(&mut b)?;
                let slot = slot(&mut b)?;
                let wt = time(&mut b)?;
                let (class, sub) = pair(&mut b)?;
                Self::Backwards {
                    t,
                    slot,
                    watermark: Position { t: wt, class, sub },
                }
            }
            2 => Self::AlreadyDispatched {
                t: time(&mut b)?,
                slot: slot(&mut b)?,
            },
            3 => Self::TooSoon {
                t: time(&mut b)?,
                slot: slot(&mut b)?,
                earliest: time(&mut b)?,
            },
            4 => Self::TimeExhausted { now: time(&mut b)? },
            5 => Self::InsExhausted,
            6 => {
                let (head, rest) = b.split_first_chunk::<4>()?;
                b = rest;
                Self::FeedOverflow {
                    feed: u32::from_le_bytes(*head),
                    t: time(&mut b)?,
                }
            }
            _ => return None,
        };
        b.is_empty().then_some(error)
    }
}

enum Payload<C, A, D> {
    Core(CoreEvent<C, A>),
    Delivery(D),
}

/// A queue entry: the key, and where its payload waits. Its order is the
/// order of its key alone; the payload never takes part in a comparison
/// (CORE 2.1), and stays in its place while the heap moves the entry.
struct Entry {
    key: OrderKey,
    at: usize,
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for Entry {}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Entry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key.cmp(&other.key)
    }
}

/// The event queue: a binary heap on the order key (CORE 2.1).
///
/// - Pop order is the key order; ties cannot happen, because `ins` is
///   unique.
/// - The watermark is the position of the last popped event, kept across
///   dispatches and when the queue runs empty. Every push must sort at or
///   after it (CORE 2.2 rule 7); the same position is allowed, with a
///   larger `ins`.
/// - Class 1 and class 2 slots are reserved, not pushed: a request for a
///   pending `(t, slot)` joins it, and a request for the dispatched one is
///   rejected.
pub struct EventQueue<C, A, D> {
    heap: BinaryHeap<Reverse<Entry>>,
    /// The payload of every pending entry, and the places left empty.
    payloads: Vec<Option<Payload<C, A, D>>>,
    free: Vec<usize>,
    next_ins: u64,
    watermark: Option<Position>,
    reserved: BTreeMap<Position, OrderKey>,
}

impl<C, A, D> Default for EventQueue<C, A, D> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C, A, D> EventQueue<C, A, D> {
    /// An empty queue, with no watermark and `ins` starting at 0.
    #[must_use]
    pub fn new() -> Self {
        Self {
            heap: BinaryHeap::new(),
            payloads: Vec::new(),
            free: Vec::new(),
            next_ins: 0,
            watermark: None,
            reserved: BTreeMap::new(),
        }
    }

    /// Number of pending events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.heap.len()
    }

    /// True if nothing is pending.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    /// The position of the last popped event, if any.
    #[must_use]
    pub const fn watermark(&self) -> Option<Position> {
        self.watermark
    }

    /// The `ins` the next push will take.
    #[must_use]
    pub const fn next_ins(&self) -> u64 {
        self.next_ins
    }

    /// The key of the next event, without popping it.
    #[must_use]
    pub fn peek_key(&self) -> Option<OrderKey> {
        self.heap.peek().map(|Reverse(entry)| entry.key)
    }

    /// Pops the next event and moves the watermark to its position.
    pub fn pop(&mut self) -> Option<Dispatch<C, A, D>> {
        let Reverse(entry) = self.heap.pop()?;
        let payload = self.payloads.get_mut(entry.at)?.take()?;
        self.free.push(entry.at);
        let position = entry.key.position();
        self.watermark = Some(position);
        self.reserved.remove(&position);
        Some(match payload {
            Payload::Core(event) => Dispatch::Core {
                key: entry.key,
                event,
            },
            Payload::Delivery(delivery) => Dispatch::Agent {
                key: entry.key,
                delivery,
            },
        })
    }

    /// Schedules a class 0 control event at `t`.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::Backwards`] or [`ScheduleError::InsExhausted`].
    pub fn push_control(&mut self, t: SimTime, control: C) -> Result<OrderKey, ScheduleError> {
        self.push(t, Payload::Core(CoreEvent::Control(control)))
    }

    /// Schedules a class 3 arrival at `t`.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::Backwards`] or [`ScheduleError::InsExhausted`].
    pub fn push_arrival(&mut self, t: SimTime, arrival: A) -> Result<OrderKey, ScheduleError> {
        self.push(t, Payload::Core(CoreEvent::Arrival(arrival)))
    }

    /// Schedules a class 4 delivery, timer or wakeup at `t`.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::Backwards`] or [`ScheduleError::InsExhausted`].
    pub fn push_delivery(&mut self, t: SimTime, delivery: D) -> Result<OrderKey, ScheduleError> {
        self.push(t, Payload::Delivery(delivery))
    }

    /// Reserves the class 1 fundamental step at `t`.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::AlreadyDispatched`], [`ScheduleError::Backwards`] or
    /// [`ScheduleError::InsExhausted`].
    pub fn reserve_fundamental(&mut self, t: SimTime) -> Result<Reservation, ScheduleError> {
        self.reserve(t, CoreEvent::Fundamental)
    }

    /// Reserves the class 2 sub-step `step` at `t`.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::AlreadyDispatched`], [`ScheduleError::Backwards`] or
    /// [`ScheduleError::InsExhausted`].
    pub fn reserve_system(
        &mut self,
        t: SimTime,
        step: SystemStep,
    ) -> Result<Reservation, ScheduleError> {
        self.reserve(t, CoreEvent::System(step))
    }

    /// Reserves `n` consecutive `ins` values for a lockstep decision
    /// delivery (CORE 2.1; `docs/design/lockstep.md` 4.1) and moves the
    /// counter past them. Returns the first one.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::InsExhausted`]; nothing is reserved.
    pub fn reserve_ins(&mut self, n: u64) -> Result<u64, ScheduleError> {
        let first = self.next_ins;
        self.next_ins = first.checked_add(n).ok_or(ScheduleError::InsExhausted)?;
        Ok(first)
    }

    /// Schedules a class 3 arrival at `t` with an `ins` reserved earlier by
    /// [`Self::reserve_ins`]; the counter does not move. The caller gives
    /// each reserved value at most once.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::Backwards`].
    pub(crate) fn push_arrival_reserved(
        &mut self,
        t: SimTime,
        arrival: A,
        ins: u64,
    ) -> Result<OrderKey, ScheduleError> {
        debug_assert!(ins < self.next_ins, "an ins that was not reserved");
        let position = Position::of(t, Slot::Arrival);
        if let Some(watermark) = self.watermark
            && position < watermark
        {
            return Err(ScheduleError::Backwards {
                t,
                slot: Slot::Arrival,
                watermark,
            });
        }
        let key = OrderKey {
            t,
            class: position.class,
            sub: position.sub,
            ins,
        };
        self.put(key, Payload::Core(CoreEvent::Arrival(arrival)));
        Ok(key)
    }

    /// Schedules a class 4 delivery at `t` with an `ins` reserved earlier by
    /// [`Self::reserve_ins`], so it runs where it would had it been pushed
    /// then. The caller gives each reserved value at most once, and none
    /// whose turn at `t` has passed.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::Backwards`].
    pub(crate) fn push_delivery_reserved(
        &mut self,
        t: SimTime,
        delivery: D,
        ins: u64,
    ) -> Result<OrderKey, ScheduleError> {
        debug_assert!(ins < self.next_ins, "an ins that was not reserved");
        let slot = Slot::Delivery;
        let position = Position::of(t, slot);
        if let Some(watermark) = self.watermark
            && position < watermark
        {
            return Err(ScheduleError::Backwards { t, slot, watermark });
        }
        let key = OrderKey {
            t,
            class: position.class,
            sub: position.sub,
            ins,
        };
        self.put(key, Payload::Delivery(delivery));
        Ok(key)
    }

    fn reserve(
        &mut self,
        t: SimTime,
        event: CoreEvent<C, A>,
    ) -> Result<Reservation, ScheduleError> {
        let slot = event.slot();
        let position = Position::of(t, slot);
        if let Some(key) = self.reserved.get(&position) {
            return Ok(Reservation::Joined(*key));
        }
        if self.watermark == Some(position) {
            return Err(ScheduleError::AlreadyDispatched { t, slot });
        }
        let key = self.push(t, Payload::Core(event))?;
        self.reserved.insert(position, key);
        Ok(Reservation::New(key))
    }

    fn push(&mut self, t: SimTime, payload: Payload<C, A, D>) -> Result<OrderKey, ScheduleError> {
        let slot = match &payload {
            Payload::Core(event) => event.slot(),
            Payload::Delivery(_) => Slot::Delivery,
        };
        let position = Position::of(t, slot);
        if let Some(watermark) = self.watermark
            && position < watermark
        {
            return Err(ScheduleError::Backwards { t, slot, watermark });
        }
        let ins = self.next_ins;
        let next_ins = ins.checked_add(1).ok_or(ScheduleError::InsExhausted)?;
        let key = OrderKey {
            t,
            class: position.class,
            sub: position.sub,
            ins,
        };
        self.put(key, payload);
        self.next_ins = next_ins;
        Ok(key)
    }

    fn put(&mut self, key: OrderKey, payload: Payload<C, A, D>) {
        let at = match self.free.pop() {
            Some(at) => at,
            None => {
                self.payloads.push(None);
                self.payloads.len() - 1
            }
        };
        if let Some(place) = self.payloads.get_mut(at) {
            *place = Some(payload);
        }
        self.heap.push(Reverse(Entry { key, at }));
    }

    /// A queue whose next `ins` is `next_ins`, to test exhaustion.
    #[cfg(test)]
    pub(crate) fn with_next_ins(next_ins: u64) -> Self {
        Self {
            next_ins,
            ..Self::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Queue = EventQueue<u32, u32, u32>;

    fn t(ns: u64) -> SimTime {
        SimTime(ns)
    }

    /// Everything a rejected request must leave unchanged.
    fn state(q: &Queue) -> (usize, u64, Option<Position>, Option<OrderKey>) {
        (q.len(), q.next_ins(), q.watermark(), q.peek_key())
    }

    #[test]
    fn keys_take_class_and_sub_from_the_slot_and_ins_from_the_counter() {
        let mut q = Queue::new();
        let a = q.push_arrival(t(5), 1).unwrap();
        let s = q.reserve_system(t(5), SystemStep::Marks).unwrap().key();
        let d = q.push_delivery(t(5), 2).unwrap();
        assert_eq!((a.class, a.sub, a.ins), (3, 0, 0));
        assert_eq!((s.class, s.sub, s.ins), (2, 3, 1));
        assert_eq!((d.class, d.sub, d.ins), (4, 0, 2));
        assert_eq!(s.slot(), Some(Slot::System(SystemStep::Marks)));
    }

    #[test]
    fn a_pending_reservation_is_joined_without_consuming_ins() {
        let mut q = Queue::new();
        let first = q.reserve_system(t(10), SystemStep::Twap).unwrap();
        let before = state(&q);
        let second = q.reserve_system(t(10), SystemStep::Twap).unwrap();
        assert_eq!(first, Reservation::New(first.key()));
        assert_eq!(second, Reservation::Joined(first.key()));
        assert_eq!(state(&q), before);
        // Another sub-step or another instant is a new event.
        assert!(matches!(
            q.reserve_system(t(10), SystemStep::Listing).unwrap(),
            Reservation::New(_)
        ));
        assert!(matches!(
            q.reserve_system(t(11), SystemStep::Twap).unwrap(),
            Reservation::New(_)
        ));
        let f1 = q.reserve_fundamental(t(10)).unwrap();
        assert_eq!(
            q.reserve_fundamental(t(10)).unwrap(),
            Reservation::Joined(f1.key())
        );
    }

    #[test]
    fn a_dispatched_slot_cannot_be_reserved_again() {
        let mut q = Queue::new();
        q.reserve_system(t(10), SystemStep::Index).unwrap();
        q.reserve_system(t(10), SystemStep::Marks).unwrap();
        assert!(matches!(
            q.pop(),
            Some(Dispatch::Core {
                event: CoreEvent::System(SystemStep::Index),
                ..
            })
        ));
        // During the dispatch of 2.1 at t = 10.
        let before = state(&q);
        assert_eq!(
            q.reserve_system(t(10), SystemStep::Index),
            Err(ScheduleError::AlreadyDispatched {
                t: t(10),
                slot: Slot::System(SystemStep::Index)
            })
        );
        assert_eq!(state(&q), before);
        // After a later sub-step of the same instant has run, it is behind
        // the watermark.
        q.pop().unwrap();
        let before = state(&q);
        assert!(matches!(
            q.reserve_system(t(10), SystemStep::Index),
            Err(ScheduleError::Backwards { .. })
        ));
        assert_eq!(state(&q), before);
        // The same for the fundamental step.
        q.reserve_fundamental(t(20)).unwrap();
        q.pop().unwrap();
        assert_eq!(
            q.reserve_fundamental(t(20)),
            Err(ScheduleError::AlreadyDispatched {
                t: t(20),
                slot: Slot::Fundamental
            })
        );
    }

    #[test]
    fn the_watermark_persists_includes_delivery_and_survives_an_empty_queue() {
        let mut q = Queue::new();
        q.push_delivery(t(7), 1).unwrap();
        q.pop().unwrap();
        assert!(q.is_empty());
        assert_eq!(
            q.watermark(),
            Some(Position {
                t: t(7),
                class: 4,
                sub: 0
            })
        );
        let before = state(&q);
        // Same t, earlier class: backwards, even with an empty queue.
        for slot_push in [
            q.push_arrival(t(7), 1).map(|_| ()),
            q.push_control(t(7), 1).map(|_| ()),
            q.reserve_system(t(7), SystemStep::Collateral).map(|_| ()),
            q.reserve_fundamental(t(7)).map(|_| ()),
            // Earlier ns within the same millisecond.
            q.push_delivery(t(6), 1).map(|_| ()),
        ] {
            assert!(matches!(slot_push, Err(ScheduleError::Backwards { .. })));
        }
        assert_eq!(state(&q), before);
        // Same position (class 4 at t = 7) is allowed, with a larger ins.
        let again = q.push_delivery(t(7), 2).unwrap();
        assert_eq!(again.ins, 1);
        q.push_control(t(8), 3).unwrap();
    }

    #[test]
    fn an_exhausted_counter_rejects_without_mutating() {
        let mut q = Queue::with_next_ins(u64::MAX - 1);
        let last = q.push_arrival(t(1), 1).unwrap();
        assert_eq!(last.ins, u64::MAX - 1);
        let before = state(&q);
        assert_eq!(q.push_arrival(t(1), 2), Err(ScheduleError::InsExhausted));
        assert_eq!(
            q.reserve_system(t(1), SystemStep::Index),
            Err(ScheduleError::InsExhausted)
        );
        assert_eq!(state(&q), before);
        // A join consumes no ins, so it still works when the counter is
        // exhausted.
        let mut q = Queue::with_next_ins(u64::MAX - 1);
        let r = q.reserve_fundamental(t(1)).unwrap();
        assert_eq!(
            q.reserve_fundamental(t(1)),
            Ok(Reservation::Joined(r.key()))
        );
    }

    /// Pushes between pops reuse the places of the payloads: each key still
    /// gets its own, and the places are never more than the most pending.
    #[test]
    fn every_key_keeps_its_payload_while_places_are_reused() {
        let mut q = Queue::new();
        let (mut x, mut now, mut most) = (7_u64, 0, 0);
        let mut pending = BTreeMap::new();
        for n in 0..5_000_u32 {
            let wide = u128::from(x) * 6_364_136_223_846_793_005 + 1;
            x = u64::try_from(wide & u128::from(u64::MAX)).unwrap();
            if x >> 62 == 0 || pending.len() > 60 {
                let Some(Dispatch::Agent { key, delivery }) = q.pop() else {
                    continue;
                };
                assert_eq!(pending.pop_first(), Some((key, delivery)));
                now = key.t.0;
            } else {
                let key = q.push_delivery(t(now + (x >> 40) % 50), n).unwrap();
                pending.insert(key, n);
            }
            most = most.max(pending.len());
            assert_eq!(q.len(), pending.len());
        }
        assert_eq!(q.payloads.len(), most);
    }

    #[test]
    fn pop_follows_the_key_and_not_the_push_order() {
        let mut q = Queue::new();
        q.push_delivery(t(2), 40).unwrap();
        q.push_arrival(t(2), 30).unwrap();
        q.reserve_system(t(2), SystemStep::Collateral).unwrap();
        q.reserve_system(t(2), SystemStep::Index).unwrap();
        q.reserve_fundamental(t(2)).unwrap();
        q.push_control(t(2), 0).unwrap();
        q.push_control(t(1), 99).unwrap();
        let mut order = Vec::new();
        while let Some(dispatch) = q.pop() {
            order.push(match dispatch {
                Dispatch::Core { key, .. } | Dispatch::Agent { key, .. } => {
                    (key.t.0, key.class, key.sub)
                }
            });
        }
        assert_eq!(
            order,
            [
                (1, 0, 0),
                (2, 0, 0),
                (2, 1, 0),
                (2, 2, 1),
                (2, 2, 8),
                (2, 3, 0),
                (2, 4, 0)
            ]
        );
    }
}
