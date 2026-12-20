//! The live arbitrage desks (feat/arb-packages): in production no
//! arbitrageur of the live taker population ever started a package. The
//! relation arbitrageurs refused every cash and carry and perpetual basis
//! of a package that is not a whole XYZ on its spot leg (spot's contract
//! is 1 XYZ in lots of 0.001), read only the best levels, which hold fewer
//! lots than a package, never evaluated the perpetual before the first
//! funding record (one run in 24), and every edge left, a few basis points
//! at most in a market quoted around consistent marks, was below the 10 bp
//! of two taker fees. With the desks' terms (fundamental block version 17)
//! the arbitrageurs take at the desks' fee tier, count one contract a lot,
//! read the levels a package sweeps and the funding rate before the first
//! record: a run of the `serve` preset trades packages, both legs filled,
//! replays and re-simulates to its hashes; the same run without the terms
//! (every run recorded before) starts none.

use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::rfull::{MarketProfile, RFullConfig, run_with_mode};
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY, RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE, fingerprint_input,
    replay_any, resim, rfull_config_of, write_rfull_run,
};
use xynthex_scenarios::takers::{LIVE_ARB_TAKER_BPS, RELATION_FIRST, TakerProfile};
use xynthex_types::{AccountId, Decimal, InstrumentId};

#[path = "support/mod.rs"]
mod support;

/// The `seconds` preset as `serve` builds it, over `seconds`, with two
/// strikes a chain (fewer option books; the relation arbitrageurs trade
/// the linear books, which are unchanged). Seed 16 starts its first
/// packages within five minutes; most seeds start theirs within ten.
fn live(seconds: u64) -> RFullConfig {
    let mut cfg = RFullConfig::seconds(16, seconds)
        .with_market(MarketProfile::LAYERED)
        .with_funding_on_grid()
        .with_roll()
        .with_takers(TakerProfile::live());
    cfg.strikes.count = 2;
    cfg
}

#[test]
fn the_live_desks_have_the_terms() {
    let p = TakerProfile::live();
    let a = p.arbitrage.expect("the desks' terms");
    assert_eq!(a.taker_bps, LIVE_ARB_TAKER_BPS);
    assert_eq!(LIVE_ARB_TAKER_BPS, Decimal::ONE);
    p.validate().unwrap();
    // The terms are recorded after the activity: without it they are
    // refused, as is a tier out of range.
    let bad = TakerProfile {
        activity: None,
        ..TakerProfile::live()
    };
    assert_eq!(bad.validate(), Err("takers.arbitrage"));
    let mut bad = TakerProfile::live();
    if let Some(a) = bad.arbitrage.as_mut() {
        a.taker_bps = Decimal::NEGATIVE_ONE;
    }
    assert_eq!(bad.validate(), Err("takers.arbitrage"));
    assert_eq!(p.arbitrageur_ids().len(), p.parity.len() + p.relation.len());
}

/// Five minutes of the live preset: the relation arbitrageurs start
/// packages and fill both legs of each, at a pace (not every market
/// update), on the desks' tier; the run records the terms, replays and
/// re-simulates to its hashes. The same run without them starts none.
/// Three five minute runs are too slow unoptimised: in release, with
/// `make gate`.
#[test]
#[ignore = "release gate: make gate"]
fn the_live_arbitrageurs_trade_packages_and_the_run_replays() {
    let cfg = live(300);
    let run = run_with_mode(&cfg, &mut Afap, true);
    assert_eq!(run.cycles.fatal, None);
    let c = run.takers.expect("the takers' counts");
    eprintln!("takers {c:?}");
    assert!(c.relation_started > 0, "{c:?}");
    assert!(c.relation_executed > 0, "{c:?}");
    // A pace, not every update: far fewer packages than evaluations.
    assert!(c.relation_started * 100 < c.relation_scans, "{c:?}");
    // The first desk (calendars and the perpetual basis) holds legs on
    // two books at least, each paid at the tier: 1 bp of at most about
    // 1,100 USDC a lot of XYZ is less than its 5 bp.
    let ledger = run.venue.exchange().ledger();
    let desk = AccountId(RELATION_FIRST);
    let legs: Vec<InstrumentId> = (0..512)
        .map(InstrumentId)
        .filter(|i| ledger.position(desk, *i).fees != 0)
        .collect();
    assert!(legs.len() >= 2, "{legs:?}");
    assert_eq!(ledger.taker_tier(desk), Some(LIVE_ARB_TAKER_BPS));
    ledger.check_zero_sum().unwrap();
    let dir = support::RunDir::new("arb-packages");
    let m = write_rfull_run(&dir, &cfg, &run, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);

    // Without the terms: the arbitrageurs as every run before ran them.
    let mut before = cfg;
    if let Some(t) = before.takers.as_mut() {
        t.arbitrage = None;
    }
    let old = run_with_mode(&before, &mut Afap, true);
    let o = old.takers.expect("the takers' counts");
    assert_eq!((o.parity_started, o.relation_started), (0, 0), "{o:?}");
    assert_eq!(old.venue.exchange().ledger().taker_tier(desk), None);
    let dir = support::RunDir::new("arb-packages-before");
    let m = write_rfull_run(&dir, &before, &old, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY);
    assert_eq!(rfull_config_of(&m).unwrap(), before);
}
