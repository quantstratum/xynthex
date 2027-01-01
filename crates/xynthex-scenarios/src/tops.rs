//! The tops an arbitrageur reads, kept as its feed delivers.
//!
//! A mark moves every maker at once, and each of its orders is a delivery of
//! the feed: reading every top again at each one was a third of the work of
//! a mark. A delivery changes only the tops of the books it names, and only
//! when its level is at the top or better.

use std::collections::BTreeMap;
use xynthex_agents::arbitrageur::{ArbEvent, Arbitrageur, BookTop};
use xynthex_core::orders::Side;
use xynthex_core::outputs::LevelDelta;
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, ArrivalSink};
use xynthex_driver::feed::{Feed, FeedMessage};
use xynthex_types::{Decimal, InstrumentId};

/// The tops of a set of instruments on a feed's replica.
#[derive(Debug, Default)]
pub(crate) struct Tops {
    tops: BTreeMap<InstrumentId, BookTop>,
    /// None moved since the arbitrageur read them.
    read: bool,
}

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
        Self {
            tops: ids.iter().map(|id| (*id, read(feed, *id))).collect(),
            read: false,
        }
    }

    /// Follows `message`, which `feed` has just applied to its replica.
    pub(crate) fn delivered(&mut self, feed: &Feed, message: &FeedMessage) {
        let mut moved = false;
        let mut set = |top: &mut BookTop, id| {
            let now = read(feed, id);
            moved |= *top != now;
            *top = now;
        };
        match message {
            FeedMessage::Deltas(deltas) => {
                for delta in deltas {
                    if let Some(top) = self.tops.get_mut(&delta.instrument)
                        && moves(top, delta)
                    {
                        set(top, delta.instrument);
                    }
                }
            }
            FeedMessage::Tops(tops) => {
                for t in tops {
                    if let Some(top) = self.tops.get_mut(&t.instrument) {
                        set(top, t.instrument);
                    }
                }
            }
        }
        debug_assert!(
            self.tops.iter().all(|(id, top)| *top == read(feed, *id)),
            "the kept tops differ from the feed's"
        );
        self.read &= !moved;
    }

    /// Gives them to `arb`, unless it has nothing to do with them: none moved
    /// since it read them, and it found no package then, at this instant.
    /// Most messages of a mark move no top.
    pub(crate) fn offer<S: ArrivalSink<AgentArrival>>(
        &mut self,
        arb: &mut Arbitrageur,
        api: &mut AgentApi<'_, S>,
        discount: Decimal,
        index: Decimal,
    ) {
        let t = api.now();
        if self.read && arb.has_nothing(t, discount, index) {
            debug_assert!(
                !arb.pays(t, &self.tops, discount, index),
                "a look skipped had a package"
            );
            return;
        }
        let event = ArbEvent::Market {
            t,
            tops: std::mem::take(&mut self.tops),
            discount,
            index,
        };
        arb.on_event(api, &event);
        if let ArbEvent::Market { tops, .. } = event {
            self.tops = tops;
        }
        self.read = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_agents::arbitrageur::{ArbParams, LegTerms, StrikeTerms};
    use xynthex_driver::agent::AgentSlot;
    use xynthex_driver::feed::{Conflation, LatencyModel};
    use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
    use xynthex_types::{AccountId, AgentId, Lots, SimDuration, SimTime, Ticks};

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
            let before = tops.tops.clone();
            tops.read = true;
            tops.delivered(&feed, &message);
            assert_eq!(tops.tops, Tops::of(&feed, kept).tops);
            let told = !tops.read;
            assert_eq!(told, before != tops.tops);
            moved += usize::from(told);
        }
        assert!(moved > 1_000, "{moved}");
    }

    struct Sink(SimTime, EventQueue<(), AgentArrival, ()>);

    impl ArrivalSink<AgentArrival> for Sink {
        fn now(&self) -> SimTime {
            self.0
        }
        fn push_arrival(&mut self, t: SimTime, a: AgentArrival) -> Result<OrderKey, ScheduleError> {
            self.1.push_arrival(t, a)
        }
    }

    /// Messages of one instant: the first leaves no package; one behind the
    /// tops is no reason to look again; one that moves a top is, and the
    /// package it opens starts at once.
    #[test]
    fn a_top_that_moves_is_looked_at_in_the_same_instant() {
        let d = |v: &str| v.parse::<Decimal>().unwrap();
        let [call, put, future] = [1, 2, 3].map(InstrumentId);
        let leg = |instrument, contract_size: &str, taker_bps: &str| LegTerms {
            instrument,
            tick: d("0.01"),
            contract_size: d(contract_size),
            lot: d("1"),
            taker_bps: d(taker_bps),
        };
        let mut arb = Arbitrageur::new(ArbParams {
            tau: d("0.1"),
            package: d("1"),
            deadline: SimDuration(1_000_000_000),
            strikes: vec![StrikeTerms {
                strike: d("100"),
                call: leg(call, "0.1", "3"),
                put: leg(put, "0.1", "3"),
                future: leg(future, "0.01", "5"),
                option_cap: d("0.125"),
                expiry_ms: 1_900_000_000_000,
            }],
        });
        let mut slot = AgentSlot::new(AgentId(2), AccountId(2), arb.descriptor(), SimDuration(1));
        let mut sink = Sink(SimTime(5_000_000_000), EventQueue::new());
        let fixed = LatencyModel::Fixed(SimDuration(1));
        let ids = [call, put, future];
        let mut feed = Feed::new(0, ids, Conflation::EveryDelta, fixed, 1).unwrap();
        let level = |instrument, side, price: u128, lots: u64| LevelDelta {
            instrument,
            side,
            price: Ticks(price),
            qty: Lots(lots),
        };
        let mut tops = Tops::of(&feed, &ids);
        let mut say = |deltas: Vec<LevelDelta>| {
            let message = FeedMessage::Deltas(deltas);
            feed.deliver(&message);
            tops.delivered(&feed, &message);
            let read = tops.read;
            let mut api = AgentApi::new(&mut slot, &mut sink);
            tops.offer(&mut arb, &mut api, d("0.99"), d("101.4037"));
            (read, arb.is_working())
        };
        let (buy, sell) = (Side::Buy, Side::Sell);
        let books = vec![
            level(call, buy, 600, 1_000),
            level(call, sell, 610, 1_000),
            level(put, buy, 490, 1_000),
            level(put, sell, 500, 1_000),
            level(future, buy, 10_110, 1_000),
            level(future, sell, 10_160, 1_000),
        ];
        assert_eq!(say(books), (false, false), "no package yet");
        assert_eq!(say(vec![level(future, buy, 10_000, 5)]), (true, false));
        let better = vec![level(future, buy, 10_150, 1_000)];
        assert_eq!(say(better), (false, true), "the package of the moved top");
    }
}
