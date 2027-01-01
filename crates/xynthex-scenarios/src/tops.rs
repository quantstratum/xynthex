//! The tops an arbitrageur reads, kept as its feed delivers.
//!
//! A mark moves every maker at once, and each of its orders is a delivery of
//! the feed: reading every top again at each one was a third of the work of
//! a mark. A delivery changes only the tops of the books it names, and only
//! when its level is at the top or better.

use std::collections::BTreeMap;
use xynthex_agents::arbitrageur::BookTop;
use xynthex_core::orders::Side;
use xynthex_core::outputs::LevelDelta;
use xynthex_driver::feed::{Feed, FeedMessage};
use xynthex_types::InstrumentId;

/// The tops of a set of instruments on a feed's replica.
#[derive(Debug, Default)]
pub(crate) struct Tops(BTreeMap<InstrumentId, BookTop>);

fn read(feed: &Feed, id: InstrumentId) -> BookTop {
    let top = feed.top(id);
    BookTop {
        bid: top.bid,
        ask: top.ask,
    }
}

/// False only if `delta` leaves the top of its side as it was: it is worse
/// than the best level, which stays.
fn moves(top: &BookTop, delta: &LevelDelta) -> bool {
    match delta.side {
        Side::Buy => top.bid.is_none_or(|(p, _)| delta.price >= p),
        Side::Sell => top.ask.is_none_or(|(p, _)| delta.price <= p),
    }
}

impl Tops {
    /// The tops of `ids` as `feed` has them.
    pub(crate) fn of(feed: &Feed, ids: &[InstrumentId]) -> Self {
        Self(ids.iter().map(|id| (*id, read(feed, *id))).collect())
    }

    /// Follows `message`, which `feed` has just applied to its replica.
    /// False if every top stays as it was.
    pub(crate) fn delivered(&mut self, feed: &Feed, message: &FeedMessage) -> bool {
        let mut moved = false;
        let mut set = |top: &mut BookTop, id| {
            let now = read(feed, id);
            moved |= *top != now;
            *top = now;
        };
        match message {
            FeedMessage::Deltas(deltas) => {
                for delta in deltas {
                    if let Some(top) = self.0.get_mut(&delta.instrument)
                        && moves(top, delta)
                    {
                        set(top, delta.instrument);
                    }
                }
            }
            FeedMessage::Tops(tops) => {
                for t in tops {
                    if let Some(top) = self.0.get_mut(&t.instrument) {
                        set(top, t.instrument);
                    }
                }
            }
        }
        debug_assert!(
            self.0.iter().all(|(id, top)| *top == read(feed, *id)),
            "the kept tops differ from the feed's"
        );
        moved
    }

    /// The tops, to give them to the arbitrageur in an event: [`Self::put`]
    /// gives them back.
    pub(crate) fn take(&mut self) -> BTreeMap<InstrumentId, BookTop> {
        std::mem::take(&mut self.0)
    }

    /// Takes back what [`Self::take`] gave.
    pub(crate) fn put(&mut self, tops: BTreeMap<InstrumentId, BookTop>) {
        self.0 = tops;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_driver::feed::{Conflation, LatencyModel};
    use xynthex_types::{Lots, SimDuration, Ticks};

    /// A pseudo random walk of levels that appear, change and empty, in one
    /// message or several, at the top and behind it: the kept tops are the
    /// feed's after each message, in release builds too.
    #[test]
    fn the_kept_tops_are_the_feeds_after_every_delivery() {
        let ids = [1, 2, 3, 4].map(InstrumentId);
        // The last one is on the feed and not among the kept.
        let kept = &ids[..3];
        let mut feed = Feed::new(
            0,
            ids.iter().copied(),
            Conflation::EveryDelta,
            LatencyModel::Fixed(SimDuration(1)),
            1,
        )
        .unwrap();
        let mut tops = Tops::of(&feed, kept);
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut moved = 0;
        for _ in 0..20_000 {
            let deltas = (0..=next(3))
                .map(|_| LevelDelta {
                    instrument: ids[usize::try_from(next(4)).unwrap()],
                    side: if next(2) == 0 { Side::Buy } else { Side::Sell },
                    price: Ticks(u128::from(1 + next(12))),
                    qty: Lots(next(3)),
                })
                .collect();
            let message = FeedMessage::Deltas(deltas);
            feed.deliver(&message);
            let before = tops.0.clone();
            let told = tops.delivered(&feed, &message);
            assert_eq!(tops.0, Tops::of(&feed, kept).0);
            assert_eq!(told, before != tops.0);
            moved += usize::from(told);
        }
        assert!(moved > 1_000, "{moved}");
        let given = tops.take();
        assert!(tops.0.is_empty());
        tops.put(given);
        assert_eq!(tops.0, Tops::of(&feed, kept).0);
    }
}
