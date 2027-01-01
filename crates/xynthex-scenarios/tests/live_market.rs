//! The live market liquidates and feels its order flow
//! (feat/liquidation-impact). Until then the `serve` presets ran with
//! liquidation off: since 1.2.23 the margin rule `xynthex-m2/3` cancelled
//! the risk increasing orders of an account below maintenance, but no
//! position was ever closed, however far under water. And the index was
//! exogenous: a 1,000 lot perpetual market order moved it not at all, so
//! the makers' quotes came back within milliseconds and the order's price
//! impact was a few basis points of book. With the presets as `serve`
//! builds them now (ADR 0014 and ADR 0017 amendments):
//!
//! - an account taken under water by a crash is liquidated: its positions
//!   are closed by the plan, the insurance fund covers the shortfall, the
//!   ledger sums to zero, and the run replays and re-simulates to its
//!   hashes; the same run before the change keeps the position open;
//! - a 1,000 lot perpetual market buy moves the index by tens of basis
//!   points, and the move decays back within minutes; before the change it
//!   did not move it at all.
//!
//! - a steady fall liquidates an account a few times, each leaving it a
//!   cushion, not at every mark (QA N34);
//! - chained orders cannot carry the index past the impact's bound (QA N37).
//!
//! Each runs minutes of the live preset twice: release only, in `make gate`.

use xynthex_core::ledger::{Asset, LedgerAccount};
use xynthex_core::liquidation::{LiquidationRecord, Outcome};
use xynthex_core::venue::VenueOutput;
use xynthex_driver::fundamental::Feedback;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunResults, Trace};
use xynthex_scenarios::rfull::{
    HostOptions, LEVERED, Levered, MarketProfile, PERP, RFullConfig, run_with_hub, run_with_mode,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE, RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP,
    RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE, fingerprint_input, replay_any, resim, rfull_config_of,
    write_rfull_run,
};
use xynthex_scenarios::takers::TakerProfile;
use xynthex_types::{AccountId, Decimal, SimDuration, SimTime};

#[path = "support/mod.rs"]
mod support;

/// The `seconds` preset as `serve` builds it but for the value agents (ADR
/// 0029), over `seconds`, with two strikes a chain (fewer option books; the
/// linear books are unchanged).
fn live(seed: u64, seconds: u64) -> RFullConfig {
    let mut cfg = RFullConfig::seconds(seed, seconds)
        .with_market(MarketProfile::LAYERED)
        .with_funding_on_grid()
        .with_roll()
        .with_takers(TakerProfile::live())
        .with_live_liquidation()
        .with_live_impact();
    cfg.strikes.count = 2;
    cfg
}

/// The run as the presets ran it before: no liquidation, no fund, an
/// exogenous index.
fn before(cfg: &RFullConfig) -> RFullConfig {
    RFullConfig {
        liquidation: None,
        fund: None,
        feedback: Feedback::Exogenous,
        impact_half_life: None,
        impact_level_cap: None,
        ..cfg.clone()
    }
}

/// The seed of the crash: one jump of the kernel below, after the
/// account's buys.
const CRASH_SEED: u64 = 1;

/// The live preset with a leveraged account (12,000 USDC, long 100
/// perpetual lots, about 100,000 USDC, from 10 s) and a declared jump
/// kernel (mean log jump -0.25, as R-M3's liquidation variants) that takes
/// it past bankruptcy.
fn crash() -> RFullConfig {
    let mut cfg = live(CRASH_SEED, 120);
    cfg.fundamental.jump_rate = Decimal::from(300_000);
    cfg.fundamental.jump_mean = Decimal::new(-25, 2);
    cfg.fundamental.jump_std = Decimal::new(2, 2);
    cfg.levered = Some(Levered {
        endowment: 12_000_000_000,
        lots: 10,
        orders: 10,
        at: SimDuration(10_000_000_000),
        every: SimDuration(2_000_000_000),
    });
    cfg
}

#[test]
#[ignore = "release gate: make gate"]
fn an_underwater_account_of_the_live_market_is_liquidated_and_the_run_replays() {
    let cfg = crash();
    let run = run_with_mode(&cfg, &mut Afap, true);
    assert_eq!(run.cycles.fatal, None);
    let levered = AccountId(LEVERED);
    let ledger = run.venue.exchange().ledger();
    let records: Vec<&LiquidationRecord> =
        run.cycles
            .liquidations
            .iter()
            .filter(|r| match r {
                LiquidationRecord::Started(v) => v.account == levered,
                LiquidationRecord::Plan { account, .. }
                | LiquidationRecord::Ended { account, .. } => *account == levered,
                _ => false,
            })
            .collect();
    eprintln!("{} liquidation records of the account", records.len());
    for r in records.iter().take(10) {
        eprintln!("  {r:?}");
    }
    assert!(
        records
            .iter()
            .any(|r| matches!(r, LiquidationRecord::Started(_))),
        "the account is liquidated"
    );
    // Closed, the loss past its cash covered by the fund.
    assert!(
        records.iter().any(|r| matches!(
            r,
            LiquidationRecord::Ended {
                outcome: Outcome::ClosedCovered,
                ..
            }
        )),
        "{records:?}"
    );
    assert_eq!(
        ledger.position(levered, PERP).q,
        0,
        "the position is closed"
    );
    let fund = cfg.fund.expect("the fund").endowment;
    let left = ledger
        .balance(LedgerAccount::Insurance, Asset::Quote)
        .unwrap();
    assert!(
        left < fund && left > 0,
        "the fund was drawn: {left} of {fund}"
    );
    ledger.check_zero_sum().unwrap();
    // Recorded (version 24, the risk record with `liq.*` and the fund, the
    // slippage cap of options),
    // replayed and re-simulated to its hashes.
    let dir = support::RunDir::new("live-liquidation");
    let m = write_rfull_run(&dir, &cfg, &run, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);

    // Before: the same crash leaves the account long and under water.
    let old_cfg = before(&cfg);
    let old = run_with_mode(&old_cfg, &mut Afap, true);
    assert!(old.cycles.liquidations.is_empty());
    assert_eq!(old.venue.exchange().ledger().position(levered, PERP).q, 100);
    let dir = support::RunDir::new("live-liquidation-before");
    let m = write_rfull_run(&dir, &old_cfg, &old, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE);
    assert_eq!(rfull_config_of(&m).unwrap(), old_cfg);
}

/// A run with liquidations as 1.2.119 ran it, one slippage cap of 5 % for
/// every order, reaches the hashes the build of 1.2.119 recorded: neither the
/// options' own cap nor the live value of 1 % changes a run that has neither
/// (QA P70). A change of the core or of the agents that is meant to move a
/// recorded run moves these too.
#[test]
#[ignore = "release gate: make gate"]
fn a_run_of_1_2_119_with_liquidations_keeps_its_hashes() {
    use xynthex_core::liquidation::LiquidationParams;
    let mut cfg = crash();
    cfg.liquidation = cfg.liquidation.map(|l| LiquidationParams {
        max_slippage: Decimal::new(5, 2),
        option_max_slippage: None,
        ..l
    });
    let run = run_with_mode(&cfg, &mut Afap, true);
    assert_eq!(run.cycles.liquidations.len(), 28);
    let dir = support::RunDir::new("live-liquidation-1-2-119");
    let m = write_rfull_run(&dir, &cfg, &run, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
    let hex = |h: &[u8]| h.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let results = m.results.unwrap();
    assert_eq!(
        hex(&results.input_hash),
        "2367a3eb1d0a577dc2f8c1c019409b2c1847a47cfc029a5528e6cfaadc7dbb09"
    );
    assert_eq!(
        hex(&results.output_hash),
        "801df9299766b6a839aeab47ef60e2d13beaff3c7262b14b623e79dccfdf3ce3"
    );
}

/// Every published index: its instant and value.
#[derive(Default)]
struct Index(Vec<(SimTime, f64)>);

impl HubSink<Out> for Index {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        for Out(o) in outputs {
            if let VenueOutput::Index(i) = o {
                self.0.push((t, i.value.try_into().unwrap_or(0.0)));
            }
        }
        Ok(())
    }
}

impl Index {
    /// The last index at or before `t`.
    fn at(&self, t: SimTime) -> f64 {
        let k = self.0.partition_point(|(s, _)| *s <= t);
        self.0[k.checked_sub(1).expect("an index by then")].1
    }
}

/// The index move, in basis points, one 1,000 lot perpetual market buy at
/// 60 s makes against the same run without it, at each delay in seconds.
fn impact_of(cfg: &RFullConfig, delays: &[u64]) -> Vec<f64> {
    let at = 60;
    let mut with = cfg.clone();
    with.levered = Some(Levered {
        endowment: 10_000_000_000_000,
        lots: 1_000,
        orders: 1,
        at: SimDuration(at * 1_000_000_000),
        every: SimDuration(0),
    });
    let mut plain = Index::default();
    let base = run_with_hub(cfg, &mut Afap, false, HostOptions::CHECKED, &mut plain);
    let mut shocked = Index::default();
    let hit = run_with_hub(&with, &mut Afap, false, HostOptions::CHECKED, &mut shocked);
    for r in [&base, &hit] {
        assert_eq!(r.cycles.fatal, None);
        r.venue.exchange().ledger().check_zero_sum().unwrap();
        // Prices stay positive and sane, the makers keep quoting.
        assert!(r.counts.fills > 1_000, "{:?}", r.counts);
    }
    for i in [&plain, &shocked] {
        assert!(i.0.iter().all(|(_, v)| *v > 900.0 && *v < 1_100.0));
    }
    let filled = hit
        .venue
        .exchange()
        .ledger()
        .position(AccountId(LEVERED), PERP)
        .q;
    assert_eq!(filled, 1_000, "the order filled");
    let t0 = cfg.start.0 + at * 1_000_000_000;
    delays
        .iter()
        .map(|d| {
            let t = SimTime(t0 + d * 1_000_000_000);
            (shocked.at(t) / plain.at(t) - 1.0) * 1e4
        })
        .collect()
}

/// ADR 0029: the value agents trade part of a large order's move back, so
/// 30 seconds later less of it is left than its decay alone leaves.
#[test]
#[ignore = "release gate: make gate"]
fn the_value_agents_take_back_part_of_a_large_order() {
    let cfg = live(7, 180);
    let delays = [2, 30];
    let alone = impact_of(&cfg, &delays);
    let traded = impact_of(&cfg.with_value_agents(), &delays);
    eprintln!("impact at {delays:?} s: {alone:?} bp, with value agents {traded:?} bp");
    assert!(traded[0] >= 20.0, "{traded:?}");
    assert!(traded[1] < 0.85 * alone[1], "{traded:?} against {alone:?}");
    assert!(traded[1] > 0.0, "{traded:?}");
}

#[test]
#[ignore = "release gate: make gate"]
fn a_large_market_order_moves_the_live_index_and_the_move_decays() {
    let cfg = live(7, 420);
    let delays = [2, 10, 60, 120, 300];
    let m = impact_of(&cfg, &delays);
    eprintln!("impact at {delays:?} s: {m:?} bp");
    // Tens of basis points at once (lambda * 1,000 XYZ is 30 bp)...
    assert!(m[0] >= 20.0 && m[0] <= 45.0, "{m:?}");
    // ...decaying with the one minute half life: about half after a
    // minute, little after five.
    assert!(m[1] > m[2] && m[2] > m[3], "{m:?}");
    assert!(m[2] < 0.75 * m[0], "{m:?}");
    assert!(m[4].abs() < 0.25 * m[0], "{m:?}");
    // Before: the index is exogenous, the order does not move it.
    let old = impact_of(&before(&cfg), &delays[..1]);
    assert!(old[0].abs() < 1.0, "{old:?}");
}

/// QA N34: the same account in a steady fall of the index, about 20 % over the
/// run. `Maintenance`, as 1.2.25 ran, stops at the first lot that brings
/// it back to maintenance and fires again at the next marks; the live target
/// leaves a cushion, so it fires a few times and keeps about as much of the
/// position.
#[test]
#[ignore = "release gate: make gate"]
fn a_slow_fall_is_a_few_liquidations_not_one_at_every_mark() {
    use xynthex_core::liquidation::{LiquidationParams, Target};
    let run = |target: Target| {
        let mut cfg = crash();
        cfg.fundamental.mu = Decimal::from(-60_000);
        cfg.fundamental.jump_rate = Decimal::ZERO;
        cfg.liquidation = cfg.liquidation.map(|l| LiquidationParams { target, ..l });
        let run = run_with_mode(&cfg, &mut Afap, false);
        assert_eq!(run.cycles.fatal, None);
        let ledger = run.venue.exchange().ledger();
        ledger.check_zero_sum().unwrap();
        let levered = AccountId(LEVERED);
        let outcomes: Vec<Outcome> = run
            .cycles
            .liquidations
            .iter()
            .filter_map(|r| match r {
                LiquidationRecord::Ended { account, outcome } if *account == levered => {
                    Some(*outcome)
                }
                _ => None,
            })
            .collect();
        let q = ledger.position(levered, PERP).q;
        eprintln!("{target:?}: {} passes, {q} lots left", outcomes.len());
        assert!(
            outcomes.iter().all(|o| *o == Outcome::Recovered),
            "{outcomes:?}"
        );
        (outcomes.len(), q)
    };
    let (before, q_before) = run(Target::Maintenance);
    let (now, q) = run(Target::MaintenanceBuffer);
    assert!(
        now >= 1 && now * 2 <= before,
        "{before} passes before, {now} now"
    );
    assert!(q > 0 && q + 15 >= q_before, "{q} left, {q_before} before");
}

/// The largest distance, as a ratio less one, of the index of `cfg` with 50
/// perpetual market buys of 4,000 lots, one a second from 30 s, from the same
/// run without them.
fn chained(cfg: &RFullConfig) -> f64 {
    let mut with = cfg.clone();
    with.levered = Some(Levered {
        endowment: 1_000_000_000_000_000,
        lots: 4_000,
        orders: 50,
        at: SimDuration(30_000_000_000),
        every: SimDuration(1_000_000_000),
    });
    let mut plain = Index::default();
    run_with_hub(cfg, &mut Afap, false, HostOptions::CHECKED, &mut plain);
    let mut pushed = Index::default();
    let hit = run_with_hub(&with, &mut Afap, false, HostOptions::CHECKED, &mut pushed);
    assert_eq!(hit.cycles.fatal, None);
    hit.venue.exchange().ledger().check_zero_sum().unwrap();
    pushed
        .0
        .iter()
        .map(|(t, v)| v / plain.at(*t) - 1.0)
        .fold(0.0, f64::max)
}

/// The fills of each account.
#[derive(Default)]
struct Fills(std::collections::BTreeMap<u32, u64>);

impl HubSink<Out> for Fills {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, _: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        for Out(o) in outputs {
            if let VenueOutput::Core(xynthex_core::outputs::CoreOutput::Fill(x)) = o {
                *self.0.entry(x.account.0).or_default() += 1;
            }
        }
        Ok(())
    }
}

/// ADR 0035: in the hosted market every linear maker trades within ten
/// minutes, those on the futures on each of the five, and so do the two
/// arbitrageurs of the perpetual basis. Those of cash and carry wait for a
/// future further from spot. Before it, most makers of a book had no fill in
/// twenty minutes.
#[test]
#[ignore = "release gate: make gate"]
fn every_maker_of_the_hosted_market_trades() {
    let cfg = RFullConfig::hosted_market(11, 600);
    let mut seen = Fills::default();
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::CHECKED, &mut seen);
    assert_eq!(run.cycles.fatal, None);
    let of = |id: u32| seen.0.get(&id).copied().unwrap_or(0);
    let makers: Vec<(u32, u64)> = xynthex_scenarios::rfull::extra_makers(&cfg)
        .into_iter()
        .map(|(id, _, _)| (id, of(id)))
        .chain((11..=17).map(|id| (id, of(id))))
        .collect();
    eprintln!("fills of the makers: {makers:?}");
    assert_eq!(makers.len(), 7 + 3 + 6 + 5 * 3);
    assert!(makers.iter().all(|(_, n)| *n >= 5), "{makers:?}");
    let relations: Vec<u64> = (4_301..=4_304).map(of).collect();
    eprintln!("fills of the relation arbitrageurs: {relations:?}");
    assert!(relations[0] > 0 && relations[3] > 0, "{relations:?}");
}

/// QA N37.
#[test]
#[ignore = "release gate: make gate"]
fn chained_orders_stay_within_the_impact_cap() {
    let cfg = live(7, 100);
    let bounded = chained(&cfg);
    let free = chained(&RFullConfig {
        impact_level_cap: None,
        ..cfg.clone()
    });
    eprintln!("50 orders of 4,000 lots: {bounded:.4} bounded, {free:.4} before");
    // 3 % in log units, 3.05 % as a ratio; the run without the orders has
    // its takers' own level, a few basis points.
    assert!(bounded > 0.025 && bounded < 0.0325, "{bounded}");
    assert!(free > 0.04, "{free}");
}
