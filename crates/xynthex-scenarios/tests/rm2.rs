//! R-M2 (XM2-18b, XM2-18d): a whole run through the dispatch loop, and the
//! exit gate on it.

use xynthex_driver::scheduler::RunEnd;
use xynthex_scenarios::hash;
use xynthex_scenarios::rm2::{Rm2Config, gate_params, replay, run};

#[test]
fn rm2_completes_settles_and_repeats() {
    let cfg = Rm2Config::short(7);
    let first = run(&cfg);
    let results = first.tape.sealed.expect("sealed");
    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    first.venue.exchange().ledger().check_zero_sum().unwrap();
    let has = |p: &str| first.tape.outputs.iter().any(|l| l.contains(p));
    for kind in [
        "Funding(",
        "Expiry(",
        "Fill(",
        "Collateral(",
        "OptionBlack76",
        "Settled",
    ] {
        assert!(has(kind), "no {kind}");
    }
    assert!(!has("Fatal"), "a fatal output");
    let again = run(&cfg);
    assert_eq!(hash(&first.tape.inputs), hash(&again.tape.inputs));
    assert_eq!(hash(&first.tape.outputs), hash(&again.tape.outputs));
    // Plan section 6 item 4: replaying the input tape on a fresh venue,
    // with no agent, gives the recorded outputs.
    let replayed = replay(&cfg, &first.tape.recorded).expect("replay");
    assert_eq!(replayed.len(), first.tape.outputs.len());
    assert_eq!(hash(&replayed), hash(&first.tape.outputs));
    // Plan section 6 item 2: bounded parity, with its evidence conditions.
    let verdict = first.report.verdict(&gate_params(&cfg), first.executed);
    assert!(verdict.passed, "{verdict:?} {:?}", first.report);
    let per_strike: u64 = first.report.strikes.values().map(|r| r.executions).sum();
    assert_eq!(per_strike, first.executed);
    assert!(first.executed > 0 && first.executed <= first.packages);
    // Plan section 6 item 1: the same hashes on x86_64 Linux and aarch64
    // macOS, since both CI jobs run this test.
    assert_eq!(
        (first.tape.inputs.len(), hash(&first.tape.inputs)),
        GOLDEN_INPUTS
    );
    assert_eq!(
        (first.tape.outputs.len(), hash(&first.tape.outputs)),
        GOLDEN_OUTPUTS
    );
}

const GOLDEN_INPUTS: (usize, u64) = (26_340, 0x2d13_48ce_e316_11f5);
const GOLDEN_OUTPUTS: (usize, u64) = (66_822, 0xe201_a84a_5fb4_6188);

/// The control: the same run with the arbitrageur off. Its metrics are
/// reported, not gated (plan section 6 item 2).
#[test]
fn rm2_control_without_the_arbitrageur_is_reported() {
    let mut cfg = Rm2Config::short(7);
    cfg.arbitrageur = false;
    let control = run(&cfg);
    control.venue.exchange().ledger().check_zero_sum().unwrap();
    let longest = control.report.strikes.values().map(|r| r.longest_run).max();
    println!("RM2 control {longest:?} {:?}", control.report);
    assert_eq!(control.packages, 0);
    assert_eq!(control.executed, 0);
}

/// The run stops at its end instant: no input after it.
#[test]
fn the_run_stops_at_its_end() {
    let mut cfg = Rm2Config::short(3);
    cfg.duration = xynthex_types::SimDuration::from_millis(3_000).unwrap();
    cfg.expiry = xynthex_types::SimDuration::from_millis(2_000).unwrap();
    cfg.window = xynthex_types::SimDuration::from_millis(1_000).unwrap();
    let r = run(&cfg);
    let results = r.tape.sealed.expect("sealed");
    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    assert_eq!(
        results.final_t,
        Some(xynthex_types::SimTime::from_millis(3_000).unwrap())
    );
    let last = r.tape.inputs.last().unwrap();
    assert!(last.ends_with("Stop"), "{last}");
}
