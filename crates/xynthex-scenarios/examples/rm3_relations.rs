//! The relation variant of R-M3 (XM3-20d) against the baseline: executions
//! per relation. `cargo run --release -p xynthex-scenarios --example
//! rm3_relations -- [seed]`.

use std::time::Instant;
use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::rfull::{RFullConfig, run_with_mode};

fn main() {
    let seed = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(7);
    for (name, cfg) in [
        ("baseline", RFullConfig::rm3_days(seed, 3)),
        ("baseline-0.02", {
            let mut c = RFullConfig::rm3_days(seed, 3);
            if let Some(p) = c.relation_arb.as_mut() {
                p.package = rust_decimal::Decimal::new(2, 2);
            }
            c
        }),
        ("mispriced", RFullConfig::rm3_relations(seed)),
    ] {
        let start = Instant::now();
        let r = run_with_mode(&cfg, &mut Afap, false);
        println!(
            "{name}: wall {:.1} s fatal {:?} report {:?}",
            start.elapsed().as_secs_f64(),
            r.cycles.fatal,
            r.relations
        );
        let router = r.venue.exchange().exchange().router();
        for id in [0u32, 1, 2, 6] {
            if let Some(slot) = router.slot(xynthex_types::InstrumentId(id)) {
                println!(
                    "  {id} {} {:?} bid {:?} ask {:?} mark {:?}",
                    slot.spec.spec().symbol,
                    slot.status,
                    slot.book.best_bid(),
                    slot.book.best_ask(),
                    r.venue.marks().get(&xynthex_types::InstrumentId(id))
                );
            }
        }
        if let Some(a) = &r.relation_arb {
            let u = a.universe();
            println!("  universe {} first {:?}", u.len(), &u[..u.len().min(12)]);
        }
        println!(
            "  index {} accepted {} rejected {}",
            r.venue.references().index(),
            r.counts.accepted,
            r.counts.rejected
        );
    }
}
