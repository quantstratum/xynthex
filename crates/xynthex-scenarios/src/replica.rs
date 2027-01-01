//! The books an arbitrageur reads, brought up to date when it reads them.
//!
//! Each arbitrageur of a profile has its own market data latency, so its own
//! books. A mark moves thousands of orders, and each was an event for each
//! of them, though most look at their books a few times a second. A message
//! waits here in the order it arrives, and only the ones at which its
//! arbitrageur looks are events: the books then take every message up to
//! that one. What it reads, and when, is what an event for each would give:
//! each message keeps the place of its event, its instant and its `ins`.
//!
//! The replicas of one fixed latency from the start of a run have the same
//! books at every instant, so they share them ([`Shared`]): the first to
//! look brings them up to date for all.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use xynthex_driver::feed::{Feed, FeedError, FeedMessage, LatencyModel};
use xynthex_types::SimTime;

/// The place of a delivery among the others: its instant, then its `ins`.
pub(crate) type Place = (SimTime, u64);

/// Past this many messages the ones that arrived are taken with no look.
const MOST_WAITING: usize = 4_096;

/// The books several replicas share.
pub(crate) struct Shared {
    books: Feed,
    /// The number of the last message taken.
    taken: u64,
}

impl Shared {
    /// Those of `feed`, which has none yet.
    pub(crate) fn new(feed: Feed) -> Self {
        Self {
            books: feed.without_source(),
            taken: 0,
        }
    }
}

/// A feed's books and the messages on their way to them. The messages of the
/// feeds of the same instruments are numbered in order, from 1.
pub(crate) struct Replica {
    /// Its latency, and its books if it shares none.
    feed: Feed,
    /// The place of its books among the shared ones.
    shared: Option<usize>,
    /// The number of the last message in its own books.
    taken: u64,
    /// By place, with their numbers.
    waiting: VecDeque<(Place, u64, Arc<FeedMessage>)>,
    /// The places that are events.
    events: BTreeSet<Place>,
}

impl Replica {
    pub(crate) fn new(feed: Feed) -> Self {
        Self {
            feed: feed.without_source(),
            shared: None,
            taken: 0,
            waiting: VecDeque::new(),
            events: BTreeSet::new(),
        }
    }

    /// The same on the shared books `at`, of a feed of the same instruments
    /// and the same fixed latency.
    pub(crate) const fn sharing(mut self, at: usize) -> Self {
        self.shared = Some(at);
        self
    }

    /// The books as of the last message taken.
    pub(crate) fn books<'a>(&'a self, all: &'a [Shared]) -> &'a Feed {
        let shared = self.shared.and_then(|at| all.get(at));
        shared.map_or(&self.feed, |s| &s.books)
    }

    /// Which shared books it reads and the last message in them: two
    /// replicas with the same answer read the same.
    pub(crate) fn version(&self, all: &[Shared]) -> Option<(usize, u64)> {
        let at = self.shared?;
        Some((at, all.get(at)?.taken))
    }

    /// See [`Feed::set_latency`]. It has its own books from now on.
    pub(crate) fn set_latency(
        &mut self,
        all: &[Shared],
        id: u32,
        latency: LatencyModel,
        run_seed: u64,
    ) {
        if let Some(s) = self.shared.take().and_then(|at| all.get(at)) {
            self.feed.take_books(&s.books);
            self.taken = s.taken;
        }
        self.feed.set_latency(id, latency, run_seed);
    }

    /// The message `number`, of an input at `t`, is on its way; `ins` is its
    /// event's. Returns its place.
    pub(crate) fn send(
        &mut self,
        all: &mut [Shared],
        t: SimTime,
        ins: u64,
        (number, message): (u64, &Arc<FeedMessage>),
    ) -> Result<Place, FeedError> {
        if self.waiting.len() >= MOST_WAITING {
            // An input at `t` comes before the deliveries at `t`.
            self.take_to(all, (t, 0));
        }
        let place = (self.feed.schedule(t)?, ins);
        self.waiting.push_back((place, number, Arc::clone(message)));
        Ok(place)
    }

    /// The books take every message up to `place`, included.
    pub(crate) fn take_to(&mut self, all: &mut [Shared], place: Place) {
        let (books, taken) = match self.shared.and_then(|at| all.get_mut(at)) {
            Some(s) => (&mut s.books, &mut s.taken),
            None => (&mut self.feed, &mut self.taken),
        };
        while let Some((_, number, message)) = self.waiting.pop_front_if(|(p, ..)| *p <= place) {
            if number > *taken {
                books.deliver(&message);
                *taken = number;
            }
        }
    }

    /// The event at `place`: the books take every message up to it.
    pub(crate) fn arrived(&mut self, all: &mut [Shared], place: Place) {
        self.events.remove(&place);
        self.take_to(all, place);
    }

    /// The instants of the messages before `place` no one looked at.
    pub(crate) fn passed(&self, place: Place) -> impl Iterator<Item = SimTime> {
        let before = self.waiting.iter().take_while(move |(p, ..)| *p < place);
        before.map(|((t, _), ..)| *t)
    }

    /// The first message waiting that arrives at `from` or later.
    pub(crate) fn first_from(&self, from: SimTime) -> Option<Place> {
        let n = self.waiting.partition_point(|((t, _), ..)| *t < from);
        self.waiting.get(n).map(|(place, ..)| *place)
    }

    /// Whether `place` has to become an event: not if it is one, or one
    /// before it is, after which the next look is worked out again.
    pub(crate) fn needs_event(&mut self, place: Place) -> bool {
        if self.events.first().is_some_and(|first| *first <= place) {
            return false;
        }
        self.events.insert(place)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_core::orders::Side;
    use xynthex_core::outputs::{CoreOutput, LevelDelta};
    use xynthex_driver::feed::Conflation;
    use xynthex_types::{InstrumentId, Lots, SimDuration, Ticks};

    /// Random looks at a feed of random latency: at each, the books are
    /// those of a feed whose every message was delivered at its instant,
    /// with its latency changed on the way too.
    #[test]
    fn a_look_reads_the_books_of_a_feed_delivered_one_by_one() {
        let ids = [1, 2, 3].map(InstrumentId);
        let latency = |mean: u64| LatencyModel::Exponential {
            floor: SimDuration(5),
            mean: SimDuration(mean),
        };
        let feed = || Feed::new(7, ids, Conflation::EveryDelta, latency(40), 1).unwrap();
        let (mut one, mut replica) = (feed(), Replica::new(feed()));
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut on_the_way = VecDeque::new();
        let mut looks = 0;
        for ins in 1..30_000_u64 {
            let t = SimTime(ins * 4);
            while on_the_way.front().is_some_and(|((at, _), _)| *at < t) {
                let (place, message): (Place, FeedMessage) = on_the_way.pop_front().unwrap();
                one.deliver(&message);
                if next(50) == 0 {
                    looks += 1;
                    replica.arrived(&mut [], place);
                    for id in ids {
                        for side in [Side::Buy, Side::Sell] {
                            assert_eq!(replica.books(&[]).levels(id, side), one.levels(id, side));
                        }
                    }
                }
            }
            if next(5_000) == 0 {
                let l = latency(1 + next(200));
                one.set_latency(7, l, ins);
                replica.set_latency(&[], 7, l, ins);
            }
            let delta = CoreOutput::Level(LevelDelta {
                instrument: ids[usize::try_from(next(3)).unwrap()],
                side: if next(2) == 0 { Side::Buy } else { Side::Sell },
                price: Ticks(u128::from(100 + next(20))),
                qty: Lots(next(3)),
            });
            let (at, message) = one.on_outputs(t, &[delta]).unwrap().unwrap();
            let sent = (ins, &Arc::new(message.clone()));
            let place = replica.send(&mut [], t, ins, sent).unwrap();
            assert_eq!(place, (at, ins));
            on_the_way.push_back((place, message));
        }
        assert!(looks > 400, "{looks} looks");
    }

    /// Three replicas of one latency on shared books, each looking when it
    /// wants, and one of them with another latency from some point on: each
    /// reads what it would on its own.
    #[test]
    fn shared_books_read_as_ones_own() {
        let id = InstrumentId(1);
        let fixed = |ns: u64| LatencyModel::Fixed(SimDuration(ns));
        let feed = || Feed::new(7, [id], Conflation::EveryDelta, fixed(90), 1).unwrap();
        let mut all = [Shared::new(feed())];
        let mut on = [0; 3].map(|at| Replica::new(feed()).sharing(at));
        let mut own = [0; 3].map(|_| Replica::new(feed()));
        let mut x = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut looks = 0;
        for n in 1..20_000_u64 {
            let t = SimTime(n * 10);
            if n == 9_000 {
                // The others looked last, and messages are on their way.
                let now = (t, 0);
                on[1].take_to(&mut all, now);
                for r in [&mut on[2], &mut own[2]] {
                    r.take_to(&mut all, now);
                }
                on[2].set_latency(&all, 7, fixed(400), 1);
                own[2].set_latency(&[], 7, fixed(400), 1);
                assert_eq!(on[2].version(&all), None);
            }
            let message = Arc::new(FeedMessage::Deltas(vec![LevelDelta {
                instrument: id,
                side: if next(2) == 0 { Side::Buy } else { Side::Sell },
                price: Ticks(u128::from(100 + next(20))),
                qty: Lots(next(3)),
            }]));
            for (k, (a, b)) in on.iter_mut().zip(&mut own).enumerate() {
                let ins = n * 3 + k as u64;
                let place = a.send(&mut all, t, ins, (n, &message)).unwrap();
                assert_eq!(b.send(&mut [], t, ins, (n, &message)).unwrap(), place);
            }
            for (a, b) in on.iter_mut().zip(&mut own) {
                if next(20) == 0 {
                    looks += 1;
                    a.take_to(&mut all, (t, u64::MAX));
                    b.take_to(&mut [], (t, u64::MAX));
                    for side in [Side::Buy, Side::Sell] {
                        let read = a.books(&all).levels(id, side);
                        assert_eq!(read, b.books(&[]).levels(id, side));
                    }
                }
            }
        }
        assert!(looks > 2_000, "{looks}");
        assert!(on[0].version(&all).is_some());
    }

    /// Messages no one looks at do not pile up, and none is lost.
    #[test]
    fn what_waits_is_bounded() {
        let id = InstrumentId(1);
        let latency = LatencyModel::Fixed(SimDuration(10));
        let feed = Feed::new(1, [id], Conflation::EveryDelta, latency, 1);
        let mut r = Replica::new(feed.unwrap());
        let n = 2 * u64::try_from(MOST_WAITING).unwrap() + 5;
        for ins in 1..=n {
            let delta = LevelDelta {
                instrument: id,
                side: Side::Buy,
                price: Ticks(u128::from(ins)),
                qty: Lots(1),
            };
            let message = Arc::new(FeedMessage::Deltas(vec![delta]));
            r.send(&mut [], SimTime(ins * 100), ins, (ins, &message))
                .unwrap();
        }
        assert!(r.waiting.len() <= MOST_WAITING);
        r.take_to(&mut [], (SimTime(u64::MAX), 0));
        assert_eq!(r.books(&[]).levels(id, Side::Buy).len() as u64, n);
    }

    /// A place is an event once, and one before it makes it wait.
    #[test]
    fn a_place_is_an_event_once() {
        let feed = Feed::new(
            1,
            [InstrumentId(1)],
            Conflation::EveryDelta,
            LatencyModel::Fixed(SimDuration(10)),
            1,
        );
        let mut r = Replica::new(feed.unwrap());
        let message = Arc::new(FeedMessage::Deltas(Vec::new()));
        for n in 1..=4 {
            r.send(&mut [], SimTime(n * 100), n, (n, &message)).unwrap();
        }
        let third = r.first_from(SimTime(250)).unwrap();
        assert_eq!(third, (SimTime(310), 3));
        assert_eq!(r.first_from(SimTime(310)), Some(third));
        assert!(r.needs_event(third));
        assert!(!r.needs_event(third));
        assert!(!r.needs_event((SimTime(410), 4)));
        let first = r.first_from(SimTime(0)).unwrap();
        assert!(r.needs_event(first));
        r.arrived(&mut [], first);
        assert!(!r.needs_event(third), "it is one already");
        r.arrived(&mut [], third);
        assert_eq!(r.first_from(SimTime(0)), Some((SimTime(410), 4)));
        assert_eq!(r.first_from(SimTime(411)), None);
    }
}
