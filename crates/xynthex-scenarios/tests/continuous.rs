//! The continuous market (XM9-M4; continuous market design 5, 6, 9.3 and
//! 11 M4): roll aware agents on a compressed calendar, the top up of agent
//! accounts as taped inputs, the configuration rules and the manifest of a
//! continuous run. The 30 day soak is `tests/continuous_soak.rs`.

use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunEnd, RunResults, Trace};
use xynthex_scenarios::rfull::{
    AGENT_CASH, Continuous, RFullConfig, RM3_DAY, replay, run_with_hub, run_with_mode,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_CONTINUOUS, fingerprint_input, replay_any, resim, rfull_config_of,
    write_rfull_run,
};
use xynthex_types::{AccountId, SimDuration, SimTime};

#[path = "support/mod.rs"]
mod support;

#[path = "support/continuous.rs"]
mod observe;

impl HubSink<Out> for observe::Observer {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        self.outputs(t, outputs);
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
}

/// The continuous preset on R-M3's compressed calendar (9 s days,
/// expiries at 3 s into a day), with R-M3's lighter load, so every
/// compressed day settles and rolls within a debug test: `days` days.
fn compressed(seed: u64, days: u64) -> RFullConfig {
    let rm3 = RFullConfig::rm3(seed);
    RFullConfig {
        start: rm3.start,
        calendar: rm3.calendar,
        window: rm3.window,
        funding: rm3.funding,
        premium_interval: rm3.premium_interval,
        strikes: rm3.strikes.clone(),
        requote_interval: rm3.requote_interval,
        noise_traders: rm3.noise_traders,
        measured: SimDuration(days * RM3_DAY.0),
        ..RFullConfig::continuous(seed, Some(1))
    }
}

fn agents(cfg: &RFullConfig) -> Vec<AccountId> {
    let mut a: Vec<AccountId> = (11..18).map(AccountId).collect();
    a.extend((0..cfg.options_mms).map(|k| AccountId(21 + k)));
    a.push(AccountId(31));
    a.extend((0..cfg.noise_traders).map(|k| AccountId(1_001 + k)));
    a
}

#[test]
fn a_continuous_run_rolls_with_its_agents_and_replays() {
    // Every agent topped up as soon as its USDC dips below the endowment:
    // the top up path runs, on the tape.
    let mut cfg = compressed(5, 3);
    cfg.continuous = Some(Continuous {
        top_up_cash: AGENT_CASH,
        ..Continuous::DEFAULT
    });
    cfg.validate().unwrap();
    let mut obs = observe::Observer::new(agents(&cfg));
    let live = run_with_hub(
        &cfg,
        &mut Afap,
        true,
        xynthex_scenarios::rfull::HostOptions::CHECKED,
        &mut obs,
    );
    let results = live.results.expect("results");
    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    assert!(obs.fatal.is_empty(), "{:?}", obs.fatal);
    live.venue.exchange().ledger().check_zero_sum().unwrap();
    // A settlement and a roll every compressed day.
    assert!(obs.expiries.len() >= 3, "{} expiries", obs.expiries.len());
    assert!(obs.rolls >= 3, "{} rolls", obs.rolls);
    // No agent order reached a settled or unknown book, and the noise
    // traders trade what the rolls listed.
    assert_eq!(obs.inactive_rejects, 0);
    assert!(obs.traded_new > 0, "no trade on a rolled instrument");
    assert_eq!(live.noise_late, 0);
    // The live book count is the venue's.
    assert_eq!(
        obs.live(),
        live.venue.exchange().exchange().router().live_books() as u64
    );
    // Funding on the epoch grid of its interval.
    assert!(!obs.funding.is_empty());
    assert!(
        obs.funding
            .iter()
            .all(|t| t.0.is_multiple_of(cfg.funding.0))
    );
    // The top ups are taped inputs, applied, as the host counted them.
    let counts = live.continuous.expect("continuous counts");
    assert!(counts.top_ups > 0);
    assert_eq!(obs.adjust_refused, 0);
    assert_eq!(obs.adjusted, counts.top_ups);
    assert_eq!(obs.adjusted_cash, counts.cash);
    assert_eq!(obs.adjusted_base, counts.base);
    // Replay equals live (CORE 9 item 4).
    let replayed = replay(&cfg, live.recorded.as_deref().unwrap()).unwrap();
    assert_eq!(replayed.input_hash, live.tape.input_hash);
    assert_eq!(replayed.output_hash, live.tape.output_hash);
}

#[test]
#[ignore = "40 compressed days, about 20 s in release: make gate"]
fn the_arbitrageur_rolls_to_the_next_chain() {
    // Long enough for the arbitrageur's chain (the second future's) to
    // settle on the compressed calendar.
    let cfg = compressed(3, 40);
    let mut obs = observe::Observer::new(agents(&cfg));
    let live = run_with_hub(
        &cfg,
        &mut Afap,
        false,
        xynthex_scenarios::rfull::HostOptions::CHECKED,
        &mut obs,
    );
    assert!(obs.fatal.is_empty(), "{:?}", obs.fatal);
    assert_eq!(obs.inactive_rejects, 0);
    let counts = live.continuous.expect("continuous counts");
    assert!(counts.arb_rolls >= 1, "{counts:?}");
}

#[test]
fn a_continuous_run_writes_version_13_and_resimulates() {
    let mut cfg = RFullConfig::continuous(11, Some(1));
    cfg.measured = SimDuration(3_000_000_000);
    cfg.noise_traders = 2;
    cfg.strikes.count = 2;
    let live = run_with_mode(&cfg, &mut Afap, true);
    let dir = support::RunDir::new("continuous-resim");
    let m = write_rfull_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_CONTINUOUS);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);
}

#[test]
fn the_continuous_configuration_is_checked() {
    let cfg = RFullConfig::continuous(1, None);
    cfg.validate().unwrap();
    // No horizon: a century validates, which MAX_HORIZON (10 years) bars
    // for every other run.
    assert!(cfg.measured > SimDuration(20 * 365 * 86_400_000_000_000));
    let mut c = RFullConfig::continuous(1, Some(30));
    c.allow_roll = false;
    assert_eq!(c.validate(), Err("continuous"));
    let mut c = RFullConfig::continuous(1, Some(30));
    c.continuous = Some(Continuous {
        top_up_cash: AGENT_CASH + 1,
        ..Continuous::DEFAULT
    });
    assert_eq!(c.validate(), Err("continuous.top_up_cash"));
    // The parity arbitrageur with rolls is refused outside the continuous
    // market, where it does not roll.
    let mut b = RFullConfig::b4(1);
    b.allow_roll = true;
    assert_eq!(b.validate(), Err("allow_roll with the parity arbitrageur"));
    // The pull: a 30 day half life at a 100 ms step, 2.7e-8.
    assert_eq!(
        Continuous::DEFAULT.pull.to_string(),
        "0.000000027",
        "{:?}",
        Continuous::DEFAULT
    );
}

#[test]
fn the_serve_preset_continuous_has_no_end() {
    // QA N25, N32: `serve` admits under `xynthex-m2/4` unless told otherwise;
    // feat/liquidation-impact: it liquidates.
    let served = |mut c: RFullConfig| {
        c.margin_rule = xynthex_core::scenario_margin::MarginRule::M2V4;
        c.with_live_liquidation()
    };
    let cfg = xynthex_scenarios::serve::parse_config(
        r#"{ "run_dir": "r", "speed": "1",
             "scenario": { "preset": "continuous", "seed": 3 },
             "gateway": { "secrets": {} } }"#,
    )
    .unwrap();
    assert_eq!(cfg.scenario, served(RFullConfig::continuous(3, None)));
    let cfg = xynthex_scenarios::serve::parse_config(
        r#"{ "run_dir": "r", "speed": "1",
             "scenario": { "preset": "continuous", "seed": 3, "length": 2 },
             "gateway": { "secrets": {} } }"#,
    )
    .unwrap();
    assert_eq!(cfg.scenario, served(RFullConfig::continuous(3, Some(2))));
}
