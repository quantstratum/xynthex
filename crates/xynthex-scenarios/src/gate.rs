//! The X-M2 exit gate (XM2-18d, plan sections 6, 6.1 and 6.2), computed at
//! each collateral view of the run. The parity metrics themselves are in
//! `xynthex-metrics` (XM5-13); this module reads the book tops from the
//! live router.

use std::collections::BTreeMap;
use xynthex_agents::arbitrageur::BookTop;
use xynthex_agents::relation_arb::{Relation, RelationArbitrageur};
use xynthex_core::orders::Side;
use xynthex_core::router::Router;
use xynthex_types::InstrumentId;

pub use xynthex_metrics::parity::{GateParams, GateVerdict, ParityReport, StrikeReport};

/// The top of `id`'s book in `router`: empty for an unknown instrument.
#[must_use]
pub fn top(router: &Router, id: InstrumentId) -> BookTop {
    let Some(slot) = router.slot(id) else {
        return BookTop::default();
    };
    let side = |price: Option<xynthex_types::Ticks>, s: Side| {
        price.and_then(|p| slot.book.level(s, p).ok().map(|q| (p, q)))
    };
    BookTop {
        bid: side(slot.book.best_bid(), Side::Buy),
        ask: side(slot.book.best_ask(), Side::Sell),
    }
}

/// One relation's packages, for the gate run (XM3-20).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelationCounts {
    /// Packages started.
    pub started: u64,
    /// Packages with an entry fill on every leg.
    pub executed: u64,
    /// Packages that lost a leg to an `AdlClose` or a settlement (not a
    /// missed leg: see `legged_out`).
    pub leg_removed: u64,
    /// Packages that missed a leg and unwound the filled one: started, never
    /// executed on every leg, and an unwind filled.
    pub legged_out: u64,
}

/// The relation arbitrageur's executions per relation (XM3-17), reported
/// by the gate run, not gated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelationReport {
    /// Counts per relation, in relation order.
    pub relations: BTreeMap<Relation, RelationCounts>,
    /// `AdlClose` reports it could not reconcile with its packages.
    pub adl_gaps: u64,
    /// True if it ended stuck: an unwind owed with no retry left, or a gap.
    pub stuck: bool,
}

impl RelationReport {
    /// The report of `agent` at the end of a run.
    #[must_use]
    pub fn of(agent: &RelationArbitrageur) -> Self {
        let mut relations: BTreeMap<Relation, RelationCounts> = BTreeMap::new();
        for r in agent.records() {
            let c = relations.entry(r.relation).or_default();
            c.started += 1;
            c.executed += u64::from(r.executed);
            c.leg_removed += u64::from(r.removal.is_some());
            c.legged_out += u64::from(!r.executed && r.unwound);
        }
        Self {
            relations,
            adl_gaps: agent.adl_gaps().len() as u64,
            stuck: agent.is_stuck(),
        }
    }

    /// Executions over every relation.
    #[must_use]
    pub fn executed(&self) -> u64 {
        self.relations.values().map(|c| c.executed).sum()
    }
}
