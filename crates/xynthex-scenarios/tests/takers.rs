//! The live taker population (feat/takers): the profile of the `serve`
//! presets `seconds` and `short` has the intended mix (speeds, sizes,
//! biases, books, behaviours, arbitrageurs with distinct latencies), its
//! ids collide with nothing, a bad profile is refused, every other preset
//! has none, and a run with it trades, records the profile (fundamental
//! block version 17 with its activity, feat/volume-activity, and its
//! arbitrage desks' terms, feat/arb-packages), replays and re-simulates to
//! its hashes.

use std::collections::BTreeSet;
use xynthex_agents::relation_arb::Relation;
use xynthex_agents::signal_taker::Signal;
use xynthex_driver::feed::LatencyModel;
use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::rfull::{MarketProfile, NOISE_FIRST, RFullConfig, run_with_mode};
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY, RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE,
    RFULL_CONFIG_SCHEMA_MARKET_POPULATION, fingerprint_input, replay_any, resim, rfull_config_of,
    rfull_manifest, write_rfull_run,
};
use xynthex_scenarios::takers::{
    LIMIT_FIRST, PARITY_FIRST, ParitySpec, RELATION_FIRST, SIGNAL_FIRST, TakerProfile,
};
use xynthex_types::{Decimal, SimDuration};

#[path = "support/mod.rs"]
mod support;

#[path = "support/before_depth.rs"]
mod before_depth;

const MS: u64 = 1_000_000;
const SEC: u64 = 1_000_000_000;

/// The `seconds` preset as `serve` builds it, over `seconds`.
fn live(seconds: u64) -> RFullConfig {
    RFullConfig::seconds(7, seconds)
        .with_market(MarketProfile::LIQUID)
        .with_funding_on_grid()
        .with_roll()
        .with_takers(TakerProfile::live())
}

/// The largest part of a latency model: its fixed value, or its floor
/// plus its mean.
fn reach(m: LatencyModel) -> u64 {
    match m {
        LatencyModel::Fixed(d) => d.0,
        LatencyModel::Exponential { floor, mean } => floor.0 + mean.0,
    }
}

#[test]
fn the_live_profile_has_the_intended_mix() {
    let p = TakerProfile::live();
    p.validate().unwrap();
    live(60).validate().unwrap();
    // Noise traders: speeds from 0.1 s to 120 s, sizes from 1 to 500
    // lots, most of them small, no two alike.
    assert_eq!(p.noise.len(), 46);
    let gaps: Vec<u64> = p.noise.iter().map(|n| n.mean_gap.0).collect();
    assert_eq!(gaps.iter().min(), Some(&(100 * MS)));
    assert_eq!(gaps.iter().max(), Some(&(120 * SEC)));
    assert!(
        gaps.iter().filter(|g| **g <= 500 * MS).count() >= 5,
        "very fast"
    );
    assert!(gaps.iter().filter(|g| **g >= 30 * SEC).count() >= 5, "slow");
    assert_eq!(p.noise.iter().map(|n| n.min_lots).min(), Some(1));
    assert_eq!(p.noise.iter().map(|n| n.max_lots).max(), Some(500));
    let large: Vec<_> = p.noise.iter().filter(|n| n.max_lots > 50).collect();
    assert!(large.len() * 5 < p.noise.len(), "a few large");
    assert!(
        large
            .iter()
            .all(|n| n.mean_gap.0 >= 40 * SEC && n.weights.perpetual == 0),
        "large orders are slow and stay off the perpetual"
    );
    let small = p.noise.iter().filter(|n| n.max_lots <= 10).count();
    assert!(small * 2 > p.noise.len(), "most are small");
    let pairs: BTreeSet<(u64, u64, u64)> = p
        .noise
        .iter()
        .map(|n| (n.mean_gap.0, n.min_lots, n.max_lots))
        .chain(
            p.limit
                .iter()
                .map(|l| (l.mean_gap.0, l.min_lots.0, l.max_lots.0)),
        )
        .collect();
    assert_eq!(pairs.len(), p.noise.len() + p.limit.len(), "no two alike");
    // Biases: neutral, buy and sell biased, within 350 to 650.
    let bias: Vec<u16> = p.noise.iter().map(|n| n.buy_per_mille).collect();
    assert!(bias.iter().all(|b| (350..=650).contains(b)));
    assert!(bias.contains(&500) && bias.iter().any(|b| *b > 500) && bias.iter().any(|b| *b < 500));
    // Books: perpetual, spot, futures and option focused traders.
    let focused = |f: &dyn Fn(&xynthex_scenarios::takers::KindWeights) -> bool| {
        p.noise.iter().filter(|n| f(&n.weights)).count()
    };
    assert!(focused(&|w| w.perpetual >= 90) >= 3);
    assert!(focused(&|w| w.spot >= 90) >= 3);
    assert!(focused(&|w| w.future >= 19 && w.perpetual == 0 && w.spot <= 5) >= 3);
    assert!(focused(&|w| w.option > 0) >= 3);
    // About B4's order rate in all (50 a second).
    let rate: f64 = gaps.iter().map(|g| 1e9 / *g as f64).sum();
    assert!((40.0..60.0).contains(&rate), "{rate}");
    // Behaviours.
    let kinds = |s: Signal| p.signal.iter().filter(|c| c.signal == s).count();
    assert_eq!(
        (kinds(Signal::Momentum), kinds(Signal::MeanReversion)),
        (3, 3)
    );
    assert_eq!(p.limit.len(), 4);
    assert!(p.limit.iter().any(|l| l.gtc_per_mille == 1_000));
    assert!(p.limit.iter().any(|l| l.gtc_per_mille < 1_000));
    // Arbitrageurs: four parity ones on distinct chains, four relation
    // ones covering the three linear relations, with distinct latencies
    // from about 0.1 ms to about 0.5 s.
    assert_eq!(p.parity.len(), 4);
    let ranks: BTreeSet<u8> = p.parity.iter().map(|a| a.rank).collect();
    assert_eq!(ranks.len(), 4);
    assert!(!ranks.contains(&1), "rank 1 is the fixed arbitrageur's");
    assert_eq!(p.relation.len(), 4);
    let relations: BTreeSet<Relation> = p
        .relation
        .iter()
        .flat_map(|r| r.relations.clone())
        .collect();
    assert_eq!(relations.len(), 3);
    let latencies: Vec<_> = p
        .parity
        .iter()
        .map(|a| a.latency)
        .chain(p.relation.iter().map(|r| r.latency))
        .collect();
    for part in [
        latencies
            .iter()
            .map(|l| reach(l.market_data))
            .collect::<BTreeSet<_>>(),
        latencies.iter().map(|l| l.orders.0).collect(),
        latencies.iter().map(|l| reach(l.reports)).collect(),
    ] {
        assert_eq!(part.len(), 8, "distinct");
        assert!(*part.first().unwrap() <= MS, "a fast one");
        assert!(*part.last().unwrap() >= 50 * MS, "a slow one");
    }
    let taus: BTreeSet<Decimal> = p.parity.iter().map(|a| a.tau).collect();
    assert_eq!(taus.len(), 4);
}

#[test]
fn the_taker_ids_collide_with_nothing() {
    let p = TakerProfile::live();
    let ids = p.ids();
    assert_eq!(ids.len(), 6 + 4 + 4 + 4);
    let noise_end = NOISE_FIRST + 2_000;
    assert!(ids.iter().all(|id| *id > noise_end && *id < 100_000));
    assert_eq!(ids[0], SIGNAL_FIRST);
    assert!(
        ids.contains(&LIMIT_FIRST) && ids.contains(&PARITY_FIRST) && ids.contains(&RELATION_FIRST)
    );
    // The run refuses repeated ids, so a valid run has none.
    live(60).validate().unwrap();
    // The arbitrageurs' report latencies are theirs; every other agent's
    // is the run's.
    assert!(p.report_latency(PARITY_FIRST).is_some());
    assert!(p.report_latency(RELATION_FIRST + 3).is_some());
    assert!(p.report_latency(RELATION_FIRST + 4).is_none());
    assert!(p.report_latency(SIGNAL_FIRST).is_none());
    assert!(p.report_latency(NOISE_FIRST).is_none());
}

#[test]
fn a_bad_profile_or_run_is_refused() {
    let ok = TakerProfile::live();
    let mut p = ok.clone();
    p.noise[0].weights.spot = 0;
    p.noise[0].weights.perpetual = 0;
    assert_eq!(p.validate(), Err("takers.noise.weights"));
    let mut p = ok.clone();
    p.parity[0].package = Decimal::new(15, 2);
    assert_eq!(p.validate(), Err("takers.parity"));
    let mut p = ok.clone();
    p.parity[0].latency.orders = SimDuration(0);
    assert_eq!(p.validate(), Err("takers.parity"));
    let mut p = ok.clone();
    p.relation[0].relations.insert(Relation::Synthetic);
    assert_eq!(p.validate(), Err("takers.relation"));
    let mut p = ok.clone();
    p.signal[0].instrument = xynthex_types::InstrumentId(1);
    assert_eq!(p.validate(), Err("takers.signal"));
    // A run must roll in the run with the market profile, and keep the
    // profile's noise traders.
    let no_roll = RFullConfig::seconds(7, 60)
        .with_market(MarketProfile::LIQUID)
        .with_funding_on_grid()
        .with_takers(ok.clone());
    assert_eq!(no_roll.validate(), Err("takers"));
    let mut more = live(60);
    more.noise_traders = 50;
    assert_eq!(more.validate(), Err("takers"));
    // Fewer: the profile's first ones (the light test venues).
    let mut fewer = live(60);
    fewer.noise_traders = 1;
    assert_eq!(fewer.validate(), Ok(()));
}

/// Every other preset and scenario keeps B4's population.
#[test]
fn only_the_live_presets_have_takers() {
    for cfg in [
        RFullConfig::b4(7),
        RFullConfig::seconds(7, 60),
        RFullConfig::rm3(7),
        RFullConfig::rm3_relations(7),
        RFullConfig::continuous(7, Some(1)),
    ] {
        assert!(cfg.takers.is_none());
        let version = rfull_manifest(&cfg, fingerprint_input())
            .unwrap()
            .fundamental
            .version;
        assert_ne!(version, RFULL_CONFIG_SCHEMA_MARKET_POPULATION);
        assert_ne!(version, RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY);
        assert_ne!(version, RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE);
    }
}

/// A short live run: every kind of taker acts, no noise order is late,
/// the manifest records the profile, and the run replays and re-simulates.
#[test]
fn a_live_run_with_the_takers_trades_replays_and_resimulates() {
    // Two strikes a chain keep the debug run short.
    let mut cfg = live(5);
    cfg.strikes.count = 2;
    let run = run_with_mode(&cfg, &mut Afap, true);
    let c = run.takers.expect("the takers' counts");
    eprintln!(
        "noise sent {} late {}; takers {c:?}; inputs {:?}",
        run.noise_sent,
        run.noise_late,
        run.results.as_ref().map(|r| r.final_t)
    );
    assert_eq!(run.noise_late, 0);
    // The market's activity (feat/volume-activity) sets the pace: this
    // seed starts in a quiet regime, about a quarter of the base rate.
    assert!(run.noise_sent > 30, "{}", run.noise_sent);
    assert!(c.limit.gtc + c.limit.ioc > 0, "{c:?}");
    assert_eq!(c.signal_rejected, 0);
    assert!(c.parity_scans > 0 && c.relation_scans > 0, "{c:?}");
    let dir = support::RunDir::new("takers-live");
    let m = write_rfull_run(&dir, &cfg, &run, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);
}

/// Arbitrageurs alike with one fixed latency, which share their books and
/// what they work out, beside one with another threshold, one of another
/// chain and two with another latency: the hashes and the counts are those
/// of each on its own books (with 1.2.118), in the first market of ADR 0035:
/// so they are also those of its makers, which take nothing past a limit.
#[test]
fn arbitrageurs_alike_do_what_each_did_alone() {
    // With the impact of that version, as a run recorded with it.
    let market = RFullConfig::hosted_market(7, 60).with_live_impact();
    let mut cfg = xynthex_scenarios::roster::apply(&before_depth::actors(), &market).unwrap();
    cfg.strikes.count = 2;
    let t = cfg.takers.as_mut().unwrap();
    let mut one = t.parity[0];
    one.tau = Decimal::new(5, 4);
    one.max_packages = 1_000;
    // The one that asks for more looks first.
    let mut all = vec![t.parity[0]];
    all.extend([one; 4]);
    all.push(ParitySpec { rank: 1, ..one });
    // Two that look at every message, one with the books of a millisecond
    // before the other's, often at the same instant.
    for ms in [1, 2] {
        let mut each = one;
        each.latency.market_data = LatencyModel::Fixed(SimDuration(ms * MS));
        each.scan = SimDuration(0);
        all.push(each);
    }
    t.parity = all;
    // Takers who only buy, most of them futures, take them off the parity.
    for n in t.noise.iter_mut().take(2) {
        (n.mean_gap, n.buy_per_mille) = (SimDuration(100 * MS), 1_000);
        (n.min_lots, n.max_lots) = (400, 500);
        n.weights.spot = 0;
        n.weights.option = 0;
        n.weights.perpetual = 1;
        n.weights.future = 20;
    }
    let run = run_with_mode(&cfg, &mut Afap, true);
    let c = run.takers.unwrap();
    let hash = run.tape.output_hash.map(|b| format!("{b:02x}")).concat();
    assert!(c.parity_started > 10, "{c:?}");
    assert_eq!(
        (c.parity_scans, c.relation_scans, hash.as_str()),
        (
            90_627,
            6_461,
            "955b1ffcc53cfc788764c3272a94b359e72749889737d36e8d1f9de837698014"
        )
    );
}
