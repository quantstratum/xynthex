//! R-FULL (XM3-18): a shortened run through the loop and the tape, with
//! replay equal to live, the noise traders on time and the counts sane.

use xynthex_driver::scheduler::{Afap, RunEnd};
use xynthex_scenarios::rfull::{BOOKS, RFullConfig, replay, run_with_mode};

#[test]
fn a_short_r_full_runs_and_replays() {
    // Ten simulated seconds: the full set and every agent, with several
    // requotes of the options maker and fills against it; the B4 example
    // runs the long ones.
    let cfg = RFullConfig::seconds(7, 10);
    let live = run_with_mode(&cfg, &mut Afap, true);
    let results = live.results.expect("results");
    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    assert_eq!(
        live.venue.exchange().exchange().router().len(),
        BOOKS as usize
    );
    live.venue.exchange().ledger().check_zero_sum().unwrap();
    // Host rule 5: every noise order at its arrival.
    assert!(live.noise_sent > 0);
    assert_eq!(live.noise_late, 0);
    assert!(live.counts.fills > 0, "{:?}", live.counts);
    assert!(live.requotes >= 5, "{} requotes", live.requotes);
    assert!(live.omm_fills > 0, "no fill against the options maker");
    // Replay equals live (CORE 9 item 4).
    let replayed = replay(&cfg, live.recorded.as_deref().unwrap()).unwrap();
    assert_eq!(replayed.input_hash, live.tape.input_hash);
    assert_eq!(replayed.output_hash, live.tape.output_hash);
}

#[test]
fn the_configuration_is_checked() {
    let mut cfg = RFullConfig::b4(1);
    cfg.validate().unwrap();
    cfg.options_mms = 0;
    assert_eq!(cfg.validate(), Err("options_mms"));
    let mut cfg = RFullConfig::b4(1);
    cfg.options_mms = 11;
    assert_eq!(cfg.validate(), Err("options_mms"));
    let mut cfg = RFullConfig::b4(1);
    // 06:58 the next day: 08:00 is past the 1 h listing lead, so it is
    // listed, and the run (65 min) reaches it.
    let min = 60_000_000_000;
    cfg.start = xynthex_types::SimTime(cfg.start.0 + (21 * 60 + 58) * min);
    assert!(cfg.validate().is_err());
}

/// The agent parameters are pinned: a change here is a change of the
/// scenario, made on purpose, and later a manifest change (XM3-20).
#[test]
fn the_agent_parameters_are_pinned() {
    use xynthex_scenarios::rfull::agent_params;
    use xynthex_types::{Decimal, Lots, SimDuration};
    let p = agent_params(SimDuration(1_000_000_000));
    assert_eq!(
        (
            p.linear.size,
            p.linear.half_spread,
            p.linear.skew,
            p.linear.limit
        ),
        (Lots(10), Decimal::new(2, 3), Decimal::new(1, 3), 10_000)
    );
    assert_eq!(
        (
            p.options.size,
            p.options.half_spread,
            p.options.skew,
            p.options.limit,
            p.options.requote_move,
            p.options.floor_ticks
        ),
        (
            Lots(1),
            Decimal::new(5, 2),
            Decimal::new(1, 2),
            1_000,
            Decimal::new(2, 3),
            1
        )
    );
    assert_eq!(p.noise.instruments.len(), BOOKS as usize);
    assert_eq!(p.noise.mean_gap, SimDuration(1_000_000_000));
    assert_eq!(
        (
            p.arb_tau,
            p.arb_package,
            p.arb_deadline,
            p.arb_option_bps,
            p.arb_future_bps
        ),
        (
            Decimal::new(1, 2),
            Decimal::ONE,
            SimDuration(500_000_000),
            3,
            5
        )
    );
}

/// XM3-16b: at 100 ms the options maker's timer requotes between mark
/// deliveries (host rule 6); the run replays. Refresh and depth are
/// covered by the next test.
#[test]
fn a_short_r_full_requotes_on_its_timer() {
    use xynthex_types::SimDuration;
    let mut cfg = RFullConfig::seconds(7, 1);
    cfg.requote_interval = SimDuration(100_000_000);
    let live = run_with_mode(&cfg, &mut Afap, true);
    let results = live.results.expect("results");
    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    // Marks reach it once in 1 s; the timer adds the rest.
    assert!(live.requotes >= 5, "{}", live.requotes);
    let replayed = replay(&cfg, live.recorded.as_deref().unwrap()).unwrap();
    assert_eq!(replayed.output_hash, live.tape.output_hash);
}

#[test]
fn a_zero_ladder_is_refused() {
    let mut cfg = RFullConfig::seconds(7, 2);
    cfg.ladder.levels = 0;
    assert_eq!(cfg.validate(), Err("ladder"));
}

/// Refresh on and two levels a side (XM3-16b): with the timer below 1 s
/// every requote replaces both sides of every series at both levels, and
/// the run still replays bit for bit (CORE 9 item 4).
#[test]
fn a_short_r_full_with_refresh_and_depth_replays() {
    use xynthex_agents::market_maker::Ladder;
    use xynthex_types::SimDuration;
    // Half a simulated second: two timer requotes after the first quote.
    let mut cfg = RFullConfig::seconds(7, 1);
    cfg.measured = SimDuration(500_000_000);
    cfg.requote_interval = SimDuration(200_000_000);
    cfg.requote_refresh = true;
    cfg.ladder = Ladder { levels: 2, step: 2 };
    let live = run_with_mode(&cfg, &mut Afap, true);
    let results = live.results.expect("results");
    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    assert!(live.requotes >= 2, "{}", live.requotes);
    assert_eq!(live.noise_late, 0);
    // Refresh took effect: the same run with depth only replaces just the
    // quotes that moved, so it applies far fewer inputs (7,737 against
    // 2,670 at seed 7).
    let mut depth_only = cfg.clone();
    depth_only.requote_refresh = false;
    let depth = run_with_mode(&depth_only, &mut Afap, false);
    assert!(
        live.counts.inputs > 2 * depth.counts.inputs,
        "{} inputs against {}",
        live.counts.inputs,
        depth.counts.inputs
    );
    // Depth took effect: with the defaults at the same interval (no
    // refresh, one level a side) the run accepts at most two thirds as
    // many orders (1,337 against 2,647).
    let mut plain = depth_only;
    plain.ladder = Ladder::ONE;
    let base = run_with_mode(&plain, &mut Afap, false);
    assert!(
        2 * live.counts.accepted > 3 * base.counts.accepted,
        "{} accepted against {}",
        live.counts.accepted,
        base.counts.accepted
    );
    let replayed = replay(&cfg, live.recorded.as_deref().unwrap()).unwrap();
    assert_eq!(replayed.input_hash, live.tape.input_hash);
    assert_eq!(replayed.output_hash, live.tape.output_hash);
}

/// The per-input zero-sum check is a host option, not configuration: B4
/// runs it off, R-M3 and the tests on, and it changes no output.
#[test]
fn the_zero_sum_check_is_a_host_option_that_changes_no_output() {
    use xynthex_driver::scheduler::Afap;
    use xynthex_scenarios::rfull::{HostOptions, run_with_options};
    let cfg = RFullConfig::seconds(7, 2);
    let checked = run_with_options(&cfg, &mut Afap, false, HostOptions::CHECKED);
    let bench = run_with_options(&cfg, &mut Afap, false, HostOptions::BENCH);
    assert_eq!(checked.cycles.zero_sum_checks, checked.counts.inputs);
    assert_eq!(checked.cycles.zero_sum_broken, None);
    assert_eq!(bench.cycles.zero_sum_checks, 0);
    assert_eq!(bench.tape.input_hash, checked.tape.input_hash);
    assert_eq!(bench.tape.output_hash, checked.tape.output_hash);
}

/// The venue refuses the reserved account even for a
/// configuration that skipped validation (replay does not validate).
#[test]
#[should_panic(expected = "external.reserved")]
fn the_r_full_venue_refuses_the_reserved_account() {
    use xynthex_core::sessions::{ExternalAccount, RESERVED_ACCOUNT};
    use xynthex_types::{BaseQ, CashQ, FeedId};
    let mut cfg = RFullConfig::seconds(7, 10);
    cfg.external = vec![ExternalAccount {
        account: RESERVED_ACCOUNT,
        cash: CashQ(0),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    let _ = replay(&cfg, &[]);
}

/// `liq.order = cash-first` is refused by R-FULL validation until a
/// margin-rs release offers the ordering (ADR 0014 section 4.1).
#[test]
fn rfull_refuses_cash_first() {
    let mut cfg = RFullConfig::rm3_liquidation(6, true);
    assert_eq!(cfg.validate(), Ok(()));
    if let Some(p) = cfg.liquidation.as_mut() {
        p.order = xynthex_core::liquidation::Order::CashFirst;
    }
    assert_eq!(cfg.validate(), Err("liq.order"));
}
