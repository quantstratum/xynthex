//! The R-M3 liquidation variants (plan section 6 item 5, XM3-20c), timed,
//! with their liquidation records. `cargo run --release -p
//! xynthex-scenarios --example rm3_liq -- [covered|adl] [seed] [days] [m2|pm]`.

use std::time::Instant;
use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::rfull::{LEVERED, RFullConfig, run_with_mode};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let covered = args.first().is_none_or(|a| a != "adl");
    let seed = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(7);
    let mut cfg = RFullConfig::rm3_liquidation(seed, covered);
    if let Some(days) = args.get(2).and_then(|d| d.parse::<u64>().ok()) {
        cfg.measured = xynthex_types::SimDuration(days * xynthex_scenarios::rfull::RM3_DAY.0);
    }
    if args.get(3).is_some_and(|r| r == "m2") {
        cfg.margin_rule = xynthex_core::scenario_margin::MarginRule::M2;
    }
    if args.get(3).is_some_and(|r| r == "pm") {
        cfg.margin_rule = xynthex_core::scenario_margin::MarginRule::ScenarioPm(
            xynthex_core::scenario_margin::PmParams::default(),
        );
    }
    cfg.validate().expect("valid");
    let start = Instant::now();
    let r = run_with_mode(&cfg, &mut Afap, false);
    println!(
        "wall {:.1} s fatal {:?}",
        start.elapsed().as_secs_f64(),
        r.cycles.fatal
    );
    for l in &r.cycles.liquidations {
        let s = format!("{l:?}");
        if s.contains(&format!("AccountId({LEVERED})"))
            || s.starts_with("Adl")
            || s.starts_with("Due")
        {
            println!("{}", &s[..s.len().min(300)]);
        }
    }
    let ledger = r.venue.exchange().ledger();
    let mut causes = std::collections::BTreeMap::new();
    for e in ledger.journal() {
        *causes.entry(format!("{:?}", e.cause)).or_insert(0u64) += 1;
    }
    println!("causes {causes:?}");
    let a = xynthex_types::AccountId(LEVERED);
    println!(
        "levered perp q {} cash {:?} index {}",
        ledger.position(a, xynthex_types::InstrumentId(6)).q,
        ledger.balance(
            xynthex_core::ledger::LedgerAccount::Participant(a),
            xynthex_core::ledger::Asset::Quote
        ),
        r.venue.references().index()
    );
    println!("liquidation records {}", r.cycles.liquidations.len());
    println!(
        "hashes {:02x?} {:02x?}",
        &r.tape.input_hash[..4],
        &r.tape.output_hash[..4]
    );
}
