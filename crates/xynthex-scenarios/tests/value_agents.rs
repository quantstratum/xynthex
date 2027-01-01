//! The value agents of the live market (ADR 0029): the `serve` presets have
//! them, they trade against a move that only the order flow made, and a run
//! with them is recorded at fundamental block version 20, replays and
//! re-simulates to its hashes. How much of a large order's move they take
//! back is measured in `tests/live_market.rs` (release only).

use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::rfull::{LEVERED, Levered, MarketProfile, PERP, RFullConfig, run_with_mode};
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE, fingerprint_input, replay_any, resim, rfull_config_of,
    write_rfull_run,
};
use xynthex_scenarios::takers::{TakerProfile, VALUE_FIRST, live_value_agents};
use xynthex_types::{AccountId, InstrumentId, SimDuration};

#[path = "support/mod.rs"]
mod support;

const SEC: u64 = 1_000_000_000;

/// The `seconds` preset as `serve` builds it, over `seconds`, with two
/// strikes a chain.
fn live(seconds: u64) -> RFullConfig {
    let mut cfg = RFullConfig::seconds(7, seconds)
        .with_market(MarketProfile::LAYERED)
        .with_funding_on_grid()
        .with_roll()
        .with_takers(TakerProfile::live())
        .with_live_liquidation()
        .with_live_impact()
        .with_value_agents();
    cfg.strikes.count = 2;
    cfg
}

#[test]
fn the_live_value_agents_differ_and_take_ids_of_their_own() {
    let agents = live_value_agents();
    assert_eq!(agents.len(), 8);
    let on = |i: InstrumentId| {
        let a: Vec<_> = agents.iter().filter(|a| a.config.instrument == i).collect();
        // From quick, small and close to slow, large and patient.
        assert!(a.windows(2).all(|w| {
            w[0].delay < w[1].delay
                && w[0].config.mean_gap < w[1].config.mean_gap
                && w[0].config.noise_bps < w[1].config.noise_bps
                && w[0].config.threshold_bps < w[1].config.threshold_bps
                && w[0].config.max_lots < w[1].config.max_lots
        }));
        a.len()
    };
    assert_eq!((on(PERP), on(InstrumentId(0))), (5, 3));
    let cfg = live(60);
    cfg.validate().unwrap();
    let ids = cfg.takers.as_ref().expect("the takers").ids();
    assert!((0..8).all(|n| ids.contains(&(VALUE_FIRST + n))));
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
    // A delay past a minute is refused.
    let mut bad = cfg;
    if let Some(t) = bad.takers.as_mut() {
        t.value[0].delay = SimDuration(60 * SEC + 1);
    }
    assert_eq!(bad.validate(), Err("takers.value"));
}

/// A 1,000 lot perpetual buy moves the index about 30 basis points from the
/// value: the agents sell to it, and the run replays.
#[test]
fn the_value_agents_sell_into_a_move_that_is_not_information() {
    let mut cfg = live(12);
    cfg.levered = Some(Levered {
        endowment: 10_000_000_000_000,
        lots: 1_000,
        orders: 1,
        at: SimDuration(3 * SEC),
        every: SimDuration(0),
    });
    let run = run_with_mode(&cfg, &mut Afap, true);
    assert_eq!(run.cycles.fatal, None);
    let c = run.takers.expect("the takers' counts");
    assert!(c.value_sent > 0, "{c:?}");
    assert!(c.value_sent - c.value_buys > c.value_buys, "{c:?}");
    let ledger = run.venue.exchange().ledger();
    assert_eq!(ledger.position(AccountId(LEVERED), PERP).q, 1_000);
    let held: i64 = (0..5)
        .map(|n| ledger.position(AccountId(VALUE_FIRST + n), PERP).q)
        .sum();
    assert!(held < 0, "short the perpetual: {held}");
    ledger.check_zero_sum().unwrap();
    let dir = support::RunDir::new("value-agents");
    let m = write_rfull_run(&dir, &cfg, &run, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);
}
