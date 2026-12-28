//! The queue of every book level, order by order (ADR 0032), from the core's
//! committed outputs.
//!
//! An order's place follows the book's own rules: a new or moved order goes
//! to the back of its level, a smaller quantity at the same price keeps the
//! place, and an iceberg order (ADR 0031) goes to the back each time it shows
//! again. Only what shows is kept in a queue. The quantities of a queue sum
//! to the quantity of its level, which every `Level` output checks.

use std::collections::BTreeMap;
use std::sync::Arc;

use xynthex_core::orders::Side;
use xynthex_core::outputs::CoreOutput;
use xynthex_types::{InstrumentId, Lots, OrderId, Ticks};

/// One order of a level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuedOrder {
    /// The order.
    pub order: OrderId,
    /// The lots it shows.
    pub qty: Lots,
}

/// The orders of one level, first to trade first; empty for a level that
/// emptied.
pub type Queue = Arc<[QueuedOrder]>;

type LevelKey = (InstrumentId, Side, Ticks);

#[derive(Debug, Clone, Copy)]
struct Order {
    at: LevelKey,
    leaves: Lots,
    shown: Lots,
    display: Option<Lots>,
    /// It rests: it has a place in its level's queue.
    queued: bool,
}

impl Order {
    fn tranche(&self) -> Lots {
        self.display.map_or(self.leaves, |d| d.min(self.leaves))
    }
}

/// The queues of a set of instruments at the last committed input.
#[derive(Debug, Default)]
pub struct Queues {
    orders: BTreeMap<OrderId, Order>,
    levels: BTreeMap<LevelKey, Vec<OrderId>>,
    /// The order of the command being applied: it rests, if it does, at the
    /// `Level` of its own price.
    entering: Option<OrderId>,
}

impl Queues {
    /// Applies one output, in emission order. The queue of the level, for a
    /// `Level`.
    pub fn apply(&mut self, out: &CoreOutput) -> Option<Queue> {
        match out {
            CoreOutput::Accepted {
                order,
                instrument,
                limit,
                side,
                qty,
                display,
                ..
            } => {
                let mut o = Order {
                    at: (*instrument, *side, *limit),
                    leaves: *qty,
                    shown: *qty,
                    display: *display,
                    queued: false,
                };
                o.shown = o.tranche();
                self.orders.insert(*order, o);
                self.entering = Some(*order);
            }
            CoreOutput::Fill(f) => {
                let o = self.orders.get_mut(&f.order)?;
                o.leaves = f.leaves;
                if !o.queued {
                    o.shown = o.tranche();
                    return None;
                }
                o.shown = Lots(o.shown.0.saturating_sub(f.qty.0));
                if o.shown.0 == 0 {
                    // Filled out, or an iceberg order's next tranche, at the
                    // back.
                    o.shown = o.tranche();
                    let (at, again) = (o.at, o.leaves.0 > 0);
                    self.leave(f.order, at);
                    if again {
                        self.levels.entry(at).or_default().push(f.order);
                    }
                }
            }
            CoreOutput::Replaced {
                order, price, qty, ..
            } => {
                let o = self.orders.get_mut(order)?;
                let at = o.at;
                let same_price = at.2 == *price;
                if same_price && *qty == o.leaves {
                    return None;
                }
                let in_place = same_price && *qty < o.leaves && o.display.is_none();
                o.leaves = *qty;
                o.shown = o.tranche();
                if !in_place {
                    o.at.2 = *price;
                    o.queued = false;
                    self.leave(*order, at);
                    self.entering = Some(*order);
                }
            }
            CoreOutput::Done { order, .. } => {
                if let Some(o) = self.orders.remove(order) {
                    self.leave(*order, o.at);
                }
            }
            CoreOutput::Level(d) => {
                return Some(self.level((d.instrument, d.side, d.price), d.qty));
            }
            _ => {}
        }
        None
    }

    fn leave(&mut self, order: OrderId, at: LevelKey) {
        if let Some(queue) = self.levels.get_mut(&at) {
            queue.retain(|o| *o != order);
            if queue.is_empty() {
                self.levels.remove(&at);
            }
        }
    }

    fn level(&mut self, at: LevelKey, qty: Lots) -> Queue {
        if let Some(id) = self.entering
            && let Some(o) = self.orders.get_mut(&id)
            && o.at == at
        {
            self.entering = None;
            o.queued = true;
            let queue = self.levels.entry(at).or_default();
            if o.display.is_some() {
                // One that traded on entry shows what the match left of its
                // tranche: the level tells how much.
                let ahead: u64 = queue
                    .iter()
                    .filter_map(|q| self.orders.get(q))
                    .map(|q| q.shown.0)
                    .sum();
                if let Some(o) = self.orders.get_mut(&id) {
                    o.shown = Lots(qty.0.saturating_sub(ahead));
                }
            }
            queue.push(id);
        }
        let queue: Queue = self
            .levels
            .get(&at)
            .into_iter()
            .flatten()
            .filter_map(|id| {
                self.orders.get(id).map(|o| QueuedOrder {
                    order: *id,
                    qty: o.shown,
                })
            })
            .collect();
        debug_assert_eq!(
            queue.iter().map(|o| o.qty.0).sum::<u64>(),
            qty.0,
            "the queue of {at:?} is its level: {queue:?}"
        );
        queue
    }
}
