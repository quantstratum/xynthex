//! The relation arbitrageur hosted in R-FULL (XM3-17-2): opt-in, wired to
//! the venue, replay equal to live. Its roll and calendar end to end run
//! on the R-M3 grid harness (tests/grid_replay.rs), where days last 120 s;
//! an R-FULL roll needs an hour of simulated time before the expiry it
//! crosses is listed. XM3-17-3 adds price tolerance: a mechanism test at a
//! negative `tau`, and the same run at `tau = 0`, where it does not trade.

use std::collections::BTreeSet;
use xynthex_agents::relation_arb::{RelArbParams, Relation, Slippage};
use xynthex_driver::scheduler::{Afap, RunEnd};
use xynthex_scenarios::rfull::{RFullConfig, replay, run_with_mode};
use xynthex_types::{Decimal, SimDuration, SimTime};

const MIN: u64 = 60_000_000_000;

fn params() -> RelArbParams {
    RelArbParams {
        // Far below zero: it trades whatever the books.
        tau: Decimal::from(-1_000),
        // The makers quote one option lot and ten future lots.
        package: Decimal::new(1, 1),
        deadline: SimDuration(500_000_000),
        option_cap: Decimal::new(125, 3),
        funding_interval: SimDuration(8 * 60 * MIN),
        basis_intervals: 3,
        unwind_retries: 100,
        scan_interval: SimDuration(1_000_000_000),
        slippage: xynthex_agents::relation_arb::Slippage::default(),
        relations: [
            Relation::CashAndCarry,
            Relation::PerpBasis,
            Relation::Calendar,
            Relation::Synthetic,
            Relation::Box,
        ]
        .into_iter()
        .collect::<BTreeSet<_>>(),
    }
}

#[test]
fn b4_keeps_it_off_and_a_roll_needs_allow_roll() {
    let cfg = RFullConfig::b4(7);
    assert!(cfg.relation_arb.is_none());
    assert!(!cfg.allow_roll);
    // 06:58 the next day: the 08:00 expiry is listed and the run reaches
    // it. Refused, unless the run allows a roll.
    let mut cfg = RFullConfig::b4(7);
    cfg.start = SimTime(cfg.start.0 + (21 * 60 + 58) * MIN);
    assert!(cfg.validate().is_err());
    cfg.allow_roll = true;
    // Not with the parity arbitrageur, which does not roll.
    assert_eq!(
        cfg.validate(),
        Err("allow_roll with the parity arbitrageur")
    );
    cfg.arbitrageur = false;
    cfg.validate().unwrap();
}

/// The hosted run of the two tests below: 10 s of R-FULL, a 0.1 XYZ
/// package on every relation, scans every second and 20 ticks of price
/// tolerance on every leg kind.
///
/// Why 20 ticks (XM3-17-3): without tolerance, every package of this run
/// had one leg's IOC refused. At arrival the venue's top held exactly the
/// package's 10 lots, but its price had moved against the order by 2 to 17
/// ticks (nine packages: 6, 2, 5, 7, 9, 9, 14, 17, 16) in the about 5 ms
/// of inbound latency since the feed batch the agent read.
fn hosted(tau: Decimal) -> RFullConfig {
    let mut p = params();
    p.tau = tau;
    p.slippage = Slippage {
        spot: 20,
        perpetual: 20,
        future: 20,
        option: 20,
    };
    let mut cfg = RFullConfig::seconds(7, 10);
    cfg.noise_traders = 5;
    cfg.relation_arb = Some(p);
    cfg
}

/// A mechanism test, not evidence of profit. `tau` is far below zero so
/// that the agent trades: it exercises execution with price tolerance, the
/// unwind path and the gate report. R-FULL holds no candidate with a
/// non-negative net even at the top (the best, the calendar of the two
/// nearest futures, is about -0.05 USDC per 0.1 XYZ package), so at a
/// `tau` of zero or more the agent correctly does not trade
/// ([`at_tau_zero_it_does_not_trade`]).
#[test]
fn mechanism_with_negative_tau_executes_unwinds_and_reports() {
    let cfg = hosted(Decimal::from(-1_000));
    let live = run_with_mode(&cfg, &mut Afap, true);
    let results = live.results.expect("results");
    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    live.venue.exchange().ledger().check_zero_sum().unwrap();
    let agent = live.relation_arb.as_ref().expect("relation arbitrageur");
    let report = live.relations.as_ref().expect("relation report");
    assert!(report.executed() > 0, "{report:?}");
    assert_eq!(
        report.relations.values().map(|c| c.started).sum::<u64>(),
        agent.records().len() as u64
    );
    // The bounded unwind path ends clean: nothing stuck, no gap.
    assert!(!report.stuck && !agent.is_stuck(), "{report:?}");
    assert_eq!(report.adl_gaps, 0);
    let replayed = replay(&cfg, live.recorded.as_deref().unwrap()).unwrap();
    assert_eq!(replayed.input_hash, live.tape.input_hash);
    assert_eq!(replayed.output_hash, live.tape.output_hash);
}

/// The same run at `tau = 0`: no package starts, so the executions above
/// come from the negative `tau`, not from an edge.
#[test]
fn at_tau_zero_it_does_not_trade() {
    let live = run_with_mode(&hosted(Decimal::ZERO), &mut Afap, false);
    let agent = live.relation_arb.as_ref().expect("relation arbitrageur");
    assert!(agent.records().is_empty(), "{:?}", agent.records());
    assert_eq!(live.relations.map(|r| r.executed()), Some(0));
}
