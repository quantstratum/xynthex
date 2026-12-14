//! The library scenarios driven by flow and agents (XM5-11,
//! `docs/design/scenarios.md` 4, 7.3 to 7.5): the funding squeeze, the
//! expiry pinning and the liquidity withdrawal as goldens, with the host
//! wake at the edges of the agent windows. Each is recorded live, written
//! as a run directory, replayed from it (CORE 9 items 2 to 4) and compared
//! with its stored input and output hashes, checked by both CI jobs; its
//! occurrence condition is then read from the output tape. Runs in
//! `make ci`.

use xynthex_driver::fundamental::Feedback;
use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::library::{
    self, AgentWindow, Behaviour, EXPIRY_PINNING_SEED, FUNDING_SQUEEZE_SEED,
    LIQUIDITY_WITHDRAWAL_SEED, Occurrence,
};
use xynthex_scenarios::rfull::{RFullConfig, run_with_mode};
use xynthex_scenarios::run_files::{
    LIBRARY_BLOCK_VERSION, LIBRARY_BLOCK_VERSION_WINDOWS, RFULL_CONFIG_SCHEMA_FEEDBACK,
    RFULL_CONFIG_SCHEMA_LIBRARY, RunFileError, fingerprint_input, replay_rfull_dir,
    rfull_config_of, rfull_manifest, write_rfull_run,
};
use xynthex_tape::identity::scenario_hash;
use xynthex_tape::manifest::Tier;
use xynthex_types::{Decimal, SimDuration};

#[path = "support/mod.rs"]
mod support;

fn hex(h: &[u8]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// Records, writes, replays and checks one golden; returns the occurrence
/// report.
fn golden(name: &str, cfg: &RFullConfig, input: &str, output: &str) -> library::OccurrenceReport {
    cfg.validate().unwrap();
    let lib = cfg.library.clone().expect("a library scenario");
    assert_eq!(lib.tier, Tier::CrossPlatform);
    // XM6-14 (ADR 0017): the scenario runs on the live process, the
    // internal kernel stepped by the live adapter, in ADR 0006 mode
    // `exogenous`, and the manifest states that mode.
    assert_eq!(cfg.feedback, Feedback::Exogenous, "{name}");
    let live = run_with_mode(cfg, &mut Afap, true);
    assert_eq!(live.cycles.fatal, None, "{name}");
    assert_eq!(live.cycles.zero_sum_broken, None, "{name}");
    assert!(
        live.fundamental_observed > 0,
        "{name}: the adapter saw no trade"
    );
    let dir = support::RunDir::new(name);
    let manifest = write_rfull_run(&dir, cfg, &live, fingerprint_input()).unwrap();
    assert_eq!(manifest.initial_config.version, RFULL_CONFIG_SCHEMA_LIBRARY);
    assert_ne!(manifest.fundamental.version, RFULL_CONFIG_SCHEMA_FEEDBACK);
    assert_eq!(
        rfull_config_of(&manifest).unwrap().feedback,
        Feedback::Exogenous
    );
    let blocks = manifest.library.as_ref().expect("the library extension");
    let version = if lib.windows.is_empty() {
        LIBRARY_BLOCK_VERSION
    } else {
        LIBRARY_BLOCK_VERSION_WINDOWS
    };
    assert_eq!(blocks.scenario.version, version);
    assert_eq!(&rfull_config_of(&manifest).unwrap(), cfg);
    let replayed = replay_rfull_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, live.tape.output_hash, "{name}");
    assert_eq!(replayed.config, *cfg);
    let report = library::check(&dir, cfg.start, &lib.occurrence).unwrap();
    println!("{name}: {report:?}");
    assert_eq!(
        (hex(&live.tape.input_hash), hex(&live.tape.output_hash)),
        (input.to_owned(), output.to_owned()),
        "{name} hashes"
    );
    report
}

#[test]
fn golden_funding_squeeze_seed_53() {
    let cfg = RFullConfig::funding_squeeze(FUNDING_SQUEEZE_SEED);
    let report = golden(
        "funding-squeeze",
        &cfg,
        FUNDING_SQUEEZE.0,
        FUNDING_SQUEEZE.1,
    );
    assert!(report.holds, "{report:?}");
}

#[test]
fn golden_expiry_pinning_seed_54() {
    let cfg = RFullConfig::expiry_pinning(EXPIRY_PINNING_SEED);
    let report = golden("expiry-pinning", &cfg, EXPIRY_PINNING.0, EXPIRY_PINNING.1);
    assert!(report.holds, "{report:?}");
}

#[test]
fn golden_liquidity_withdrawal_seed_55() {
    let cfg = RFullConfig::liquidity_withdrawal(LIQUIDITY_WITHDRAWAL_SEED);
    let report = golden(
        "liquidity-withdrawal",
        &cfg,
        LIQUIDITY_WITHDRAWAL.0,
        LIQUIDITY_WITHDRAWAL.1,
    );
    assert!(report.holds, "{report:?}");
}

/// The occurrence conditions are not vacuous: without its mechanism a
/// scenario's golden seed misses its condition.
#[test]
fn without_the_mechanism_the_conditions_fail() {
    for cfg in [
        RFullConfig::funding_squeeze(FUNDING_SQUEEZE_SEED),
        RFullConfig::expiry_pinning(EXPIRY_PINNING_SEED),
        RFullConfig::liquidity_withdrawal(LIQUIDITY_WITHDRAWAL_SEED),
    ] {
        let lib = cfg.library.clone().unwrap();
        let plain = RFullConfig {
            library: None,
            noise_focus: None,
            ..cfg.clone()
        };
        plain.validate().unwrap();
        let live = run_with_mode(&plain, &mut Afap, true);
        let dir = support::RunDir::new(&format!("{}-plain", lib.name));
        write_rfull_run(&dir, &plain, &live, fingerprint_input()).unwrap();
        let report = library::check(&dir, plain.start, &lib.occurrence).unwrap();
        println!("{} plain: {report:?}", lib.name);
        assert!(!report.holds, "{}: {report:?}", lib.name);
    }
}

const FUNDING_SQUEEZE: (&str, &str) = (
    "4cbcfccbb899623d1d6553ed5bf5d841aaad9a4dc564db334d7cb6242fa0b708",
    "eee65c2a93ee73991036fece63f7069fabdac5e57e352539701aca075615f45d",
);
const EXPIRY_PINNING: (&str, &str) = (
    "456293d95cf3815fdeb133f23e4ce0175f5ac875b3c354c05aa3946e1698daf5",
    "773c897153c4ae5f9756753d814578c5cd077a27b80f717c48eb10ccfbdfb5d7",
);
const LIQUIDITY_WITHDRAWAL: (&str, &str) = (
    "f90f66cc1faca14370f59e4aeb46ba2f794ea717057877d79050e2e25ef69661",
    "4a7e47bb45afed91e7deb083610a73960f8334a446bceff447704a172dc92fa6",
);

/// The windows enter the scenario hash and the occurrence thresholds do
/// not; a scenario with windows writes scenario block version 2, one
/// without keeps version 1, and a block whose version does not match its
/// windows is refused.
#[test]
fn windows_in_the_manifest_and_the_identity() {
    let input = fingerprint_input();
    let m = |c: &RFullConfig| rfull_manifest(c, input.clone()).unwrap();
    let h = |m: &xynthex_tape::manifest::Manifest| scenario_hash(m).unwrap();
    let squeeze = RFullConfig::funding_squeeze(FUNDING_SQUEEZE_SEED);
    let withdrawal = RFullConfig::liquidity_withdrawal(FUNDING_SQUEEZE_SEED);
    let pinning = RFullConfig::expiry_pinning(FUNDING_SQUEEZE_SEED);
    let (ms, mw, mp) = (m(&squeeze), m(&withdrawal), m(&pinning));
    let version =
        |m: &xynthex_tape::manifest::Manifest| m.library.as_ref().unwrap().scenario.version;
    assert_eq!(version(&ms), LIBRARY_BLOCK_VERSION_WINDOWS);
    assert_eq!(version(&mw), LIBRARY_BLOCK_VERSION_WINDOWS);
    assert_eq!(version(&mp), LIBRARY_BLOCK_VERSION);
    assert_ne!(h(&ms), h(&mw));
    assert_ne!(h(&mw), h(&mp));
    // A moved window changes the hash.
    let mut later = withdrawal.clone();
    for w in &mut later.library.as_mut().unwrap().windows {
        w.to = SimDuration(w.to.0 + 1_000_000);
    }
    later.validate().unwrap();
    assert_ne!(h(&m(&later)), h(&mw));
    // A changed threshold does not.
    let mut lower = withdrawal.clone();
    if let Some(Occurrence::LiquidityWithdrawal { max_ratio, .. }) =
        lower.library.as_mut().map(|l| &mut l.occurrence)
    {
        *max_ratio = Decimal::new(20, 2);
    }
    let ml = m(&lower);
    assert_ne!(ml.library, mw.library);
    assert_eq!(h(&ml), h(&mw));
    // Each round trips through its manifest.
    for (cfg, man) in [(&squeeze, &ms), (&withdrawal, &mw), (&pinning, &mp)] {
        assert_eq!(&rfull_config_of(man).unwrap(), cfg);
    }
    // Version 1 with windows, and version 2 without, are refused.
    for (man, v) in [
        (&ms, LIBRARY_BLOCK_VERSION),
        (&mp, LIBRARY_BLOCK_VERSION_WINDOWS),
    ] {
        let mut bad = man.clone();
        bad.library.as_mut().unwrap().scenario.version = v;
        assert!(matches!(
            rfull_config_of(&bad),
            Err(RunFileError::InvalidConfig {
                field: "library.agents"
            })
        ));
    }
}

/// Windows out of their domain are refused by validation, typed.
#[test]
fn bad_windows_are_refused() {
    let s = |n: u64| SimDuration(n * 1_000_000_000);
    let with = |cfg: RFullConfig, windows: Vec<AgentWindow>| {
        let mut cfg = cfg;
        cfg.library.as_mut().unwrap().windows = windows;
        cfg.validate()
    };
    let w = |agent, from, to, behaviour| AgentWindow {
        agent,
        from,
        to,
        behaviour,
    };
    let squeeze = || RFullConfig::funding_squeeze(FUNDING_SQUEEZE_SEED);
    let pinning = || RFullConfig::expiry_pinning(EXPIRY_PINNING_SEED);
    for (cfg, windows, field) in [
        (
            squeeze(),
            vec![w(1_001, s(2), s(2), Behaviour::Focus)],
            "library.agents.span",
        ),
        (
            squeeze(),
            vec![w(1_001, s(2), s(19), Behaviour::Focus)],
            "library.agents.span",
        ),
        (
            squeeze(),
            vec![w(11, s(1), s(2), Behaviour::Focus)],
            "library.agents.behaviour",
        ),
        (
            squeeze(),
            vec![w(1_001, s(1), s(2), Behaviour::Withdraw)],
            "library.agents.behaviour",
        ),
        (
            squeeze(),
            vec![w(1_011, s(1), s(2), Behaviour::Focus)],
            "library.agents.behaviour",
        ),
        // A focus window needs the run's noise focus.
        (
            pinning(),
            vec![w(1_001, s(1), s(2), Behaviour::Focus)],
            "library.agents.behaviour",
        ),
        (
            squeeze(),
            vec![
                w(1_002, s(1), s(2), Behaviour::Focus),
                w(1_001, s(1), s(2), Behaviour::Focus),
            ],
            "library.agents.order",
        ),
        (
            squeeze(),
            vec![
                w(1_001, s(1), s(3), Behaviour::Focus),
                w(1_001, s(3), s(4), Behaviour::Focus),
            ],
            "library.agents.order",
        ),
    ] {
        assert_eq!(with(cfg, windows), Err(field));
    }
    // The focus names a linear book: the perpetual is one, an option not.
    let mut option = squeeze();
    option.noise_focus.as_mut().unwrap().instrument = xynthex_types::InstrumentId(7);
    assert_eq!(option.validate(), Err("noise_focus.instrument"));
}

/// Occurrence thresholds out of their domain are refused, typed.
#[test]
fn out_of_domain_flow_occurrences_are_refused() {
    let s = |n: u64| SimDuration(n * 1_000_000_000);
    let with = |cfg: RFullConfig, o: Occurrence| {
        let mut cfg = cfg;
        cfg.library.as_mut().unwrap().occurrence = o;
        cfg.validate()
    };
    let cfg = || RFullConfig::expiry_pinning(EXPIRY_PINNING_SEED);
    let fs = |at: Vec<SimDuration>, rate| Occurrence::FundingSqueeze {
        instrument: 6,
        at,
        rate,
    };
    let ep = |expiry, strike, tolerance| Occurrence::ExpiryPinning {
        expiry,
        strike,
        tolerance,
    };
    let lw = |books: Vec<u32>, during, max_ratio| Occurrence::LiquidityWithdrawal {
        books,
        base: (s(1), s(4)),
        during,
        max_ratio,
        empty: (s(4), s(7)),
    };
    let r = Decimal::new(1, 1);
    for (o, field) in [
        (fs(vec![], r), "occurrence.funding_instants"),
        (fs(vec![s(9), s(9)], r), "occurrence.funding_instants"),
        (fs(vec![s(19)], r), "occurrence.funding_instants"),
        (fs(vec![s(9)], Decimal::from(2)), "occurrence.rate"),
        (ep(s(0), 1010, r), "occurrence.expiry"),
        (ep(s(19), 1010, r), "occurrence.expiry"),
        (ep(s(12), 0, r), "occurrence.strike"),
        (ep(s(12), 1010, Decimal::from(-1)), "occurrence.tolerance"),
        (lw(vec![], (s(5), s(7)), r), "occurrence.books"),
        (lw(vec![6, 0], (s(5), s(7)), r), "occurrence.books"),
        (lw(vec![0], (s(7), s(5)), r), "occurrence.spans"),
        (lw(vec![0], (s(5), s(19)), r), "occurrence.spans"),
        (
            lw(vec![0], (s(5), s(7)), Decimal::ZERO),
            "occurrence.max_ratio",
        ),
        (
            lw(vec![0], (s(5), s(7)), Decimal::from(2)),
            "occurrence.max_ratio",
        ),
    ] {
        assert_eq!(with(cfg(), o), Err(field));
    }
}
