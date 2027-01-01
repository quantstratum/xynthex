//! The books an arbitrageur reads, brought up to date when it reads them.
//!
//! Each arbitrageur of a profile has its own market data latency, so its own
//! books. A mark moves thousands of orders, and each was an event for each
//! of them, though most look at their books a few times a second. A message
//! waits here in the order it arrives, and only the ones at which its
//! arbitrageur looks are events: the books then take every message up to
//! that one. What it reads, and when, is what an event for each would give:
//! each message keeps the place of its event, its instant and its `ins`.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use xynthex_driver::feed::{Feed, FeedError, FeedMessage, LatencyModel};
use xynthex_types::SimTime;

/// The place of a delivery among the others: its instant, then its `ins`.
pub(crate) type Place = (SimTime, u64);

/// Past this many messages the ones that arrived are taken with no look.
const MOST_WAITING: usize = 4_096;

/// A feed's books and the messages on their way to them.
pub(crate) struct Replica {
    feed: Feed,
    /// By place.
    waiting: VecDeque<(Place, Arc<FeedMessage>)>,
    /// The places that are events.
    events: BTreeSet<Place>,
}

impl Replica {
    pub(crate) fn new(feed: Feed) -> Self {
        Self {
            feed: feed.without_source(),
            waiting: VecDeque::new(),
            events: BTreeSet::new(),
        }
    }

    /// The books as of the last message taken.
    pub(crate) const fn books(&self) -> &Feed {
        &self.feed
    }

    /// See [`Feed::set_latency`].
    pub(crate) fn set_latency(&mut self, id: u32, latency: LatencyModel, run_seed: u64) {
        self.feed.set_latency(id, latency, run_seed);
    }

    /// `message`, of an input at `t`, is on its way; `ins` is its event's.
    /// Returns its place.
    pub(crate) fn send(
        &mut self,
        t: SimTime,
        ins: u64,
        message: &Arc<FeedMessage>,
    ) -> Result<Place, FeedError> {
        if self.waiting.len() >= MOST_WAITING {
            // An input at `t` comes before the deliveries at `t`.
            self.take_to((t, 0));
        }
        let place = (self.feed.schedule(t)?, ins);
        self.waiting.push_back((place, Arc::clone(message)));
        Ok(place)
    }

    /// The books take every message up to `place`, included.
    pub(crate) fn take_to(&mut self, place: Place) {
        while let Some((_, message)) = self.waiting.pop_front_if(|(p, _)| *p <= place) {
            self.feed.deliver(&message);
        }
    }

    /// The event at `place`: the books take every message up to it.
    pub(crate) fn arrived(&mut self, place: Place) {
        self.events.remove(&place);
        self.take_to(place);
    }

    /// The instants of the messages before `place` no one looked at.
    pub(crate) fn passed(&self, place: Place) -> impl Iterator<Item = SimTime> {
        let before = self.waiting.iter().take_while(move |(p, _)| *p < place);
        before.map(|((t, _), _)| *t)
    }

    /// The first message waiting that arrives at `from` or later.
    pub(crate) fn first_from(&self, from: SimTime) -> Option<Place> {
        let n = self.waiting.partition_point(|((t, _), _)| *t < from);
        self.waiting.get(n).map(|(place, _)| *place)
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
                    replica.arrived(place);
                    for id in ids {
                        for side in [Side::Buy, Side::Sell] {
                            assert_eq!(replica.books().levels(id, side), one.levels(id, side));
                        }
                    }
                }
            }
            if next(5_000) == 0 {
                let l = latency(1 + next(200));
                one.set_latency(7, l, ins);
                replica.set_latency(7, l, ins);
            }
            let delta = CoreOutput::Level(LevelDelta {
                instrument: ids[usize::try_from(next(3)).unwrap()],
                side: if next(2) == 0 { Side::Buy } else { Side::Sell },
                price: Ticks(u128::from(100 + next(20))),
                qty: Lots(next(3)),
            });
            let (at, message) = one.on_outputs(t, &[delta]).unwrap().unwrap();
            let place = replica.send(t, ins, &Arc::new(message.clone())).unwrap();
            assert_eq!(place, (at, ins));
            on_the_way.push_back((place, message));
        }
        assert!(looks > 400, "{looks} looks");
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
            r.send(SimTime(ins * 100), ins, &message).unwrap();
        }
        assert!(r.waiting.len() <= MOST_WAITING);
        r.take_to((SimTime(u64::MAX), 0));
        assert_eq!(r.books().levels(id, Side::Buy).len() as u64, n);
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
            r.send(SimTime(n * 100), n, &message).unwrap();
        }
        let third = r.first_from(SimTime(250)).unwrap();
        assert_eq!(third, (SimTime(310), 3));
        assert_eq!(r.first_from(SimTime(310)), Some(third));
        assert!(r.needs_event(third));
        assert!(!r.needs_event(third));
        assert!(!r.needs_event((SimTime(410), 4)));
        let first = r.first_from(SimTime(0)).unwrap();
        assert!(r.needs_event(first));
        r.arrived(first);
        assert!(!r.needs_event(third), "it is one already");
        r.arrived(third);
        assert_eq!(r.first_from(SimTime(0)), Some((SimTime(410), 4)));
        assert_eq!(r.first_from(SimTime(411)), None);
    }
}
