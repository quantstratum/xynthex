//! Soft continuity through `serve`: a run starts where the previous one
//! ended (its final instant, on the schedule grid, and its index, from
//! `carry.json`), and as configured, loudly, without a usable carry or
//! with one of another scenario; a declared start or `s0` wins. The
//! scenario side (option marks after a continued start, the expiry skip,
//! the strikes) is in `xynthex-scenarios/tests/continuity.rs`.

use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::{Speed, SystemWall};
use xynthex_gateway::diag::Protocol;
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_scenarios::rfull::fresh_venue;
use xynthex_scenarios::serve::{
    BadConfigFile, CARRY_FILE, Carry, Continued, Continuity, GatewayConfig, ServeConfig,
    continue_from_carry, parse_config, scenario_identity, serve_with,
};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration, SimTime};

const EXT: AccountId = AccountId(100);

fn runs_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("continuity-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn light(base: RFullConfig) -> RFullConfig {
    let mut s = base;
    s.options_mms = 1;
    s.extra_feeds = 0;
    s.latency_agents = 0;
    s.noise_traders = 1;
    s.arbitrageur = false;
    s.strikes.count = 2;
    s
}

fn config(runs: &Path, name: &str, seconds: u64, resume: bool) -> ServeConfig {
    let mut scenario = light(RFullConfig::seconds(7, seconds));
    scenario.external = vec![ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    scenario.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }];
    ServeConfig {
        scenario,
        run_dir: runs.join(name),
        speed: Speed::new(Decimal::from(4)).unwrap(),
        gateway: GatewayConfig {
            secrets: vec![(EXT, b"pw".to_vec())],
            stop_grace: Duration::from_secs(600),
            listeners: vec![(Protocol::Ws, "127.0.0.1:0".parse().unwrap())],
            ..GatewayConfig::default()
        },
        continuity: Continuity {
            resume,
            carry: Some(runs.join(CARRY_FILE)),
            preset: "seconds".to_owned(),
            ..Continuity::default()
        },
        history: None,
        previous_run: None,
    }
}

fn run(cfg: &ServeConfig) -> xynthex_tape::Manifest {
    let (_tx, rx) = channel();
    serve_with(cfg, SystemWall::new(), &rx, |_| Vec::new(), |_| {})
        .unwrap()
        .manifest
}

fn carry_of(runs: &Path) -> Carry {
    Carry::from_json(&std::fs::read_to_string(runs.join(CARRY_FILE)).unwrap()).unwrap()
}

/// Two consecutive runs: the second starts at the first's final instant
/// rounded up to the schedule grid, with its last index as its initial
/// value, so its first index is the first's last (`I_t = S_t`); the start
/// and value are in its manifest.
#[test]
fn a_run_continues_where_the_previous_one_ended() {
    let runs = runs_dir("two");
    let first = run(&config(&runs, "a", 8, false));
    let carried = carry_of(&runs);
    let final_t = first.results.as_ref().and_then(|r| r.final_t).unwrap();
    assert_eq!(carried.t, final_t);
    assert_ne!(carried.index, Decimal::ONE_THOUSAND, "the index moved");

    let mut second = config(&runs, "b", 8, true);
    let grid = second.scenario.schedule_grid().0;
    let start = SimTime(final_t.0.div_ceil(grid) * grid);
    let (continued, warnings) = continue_from_carry(&mut second);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(continued, Continued::Carried(carried.clone(), start));
    assert_eq!(second.scenario.start, start);
    // Its first published index is the first run's last (`I_t = S_t`).
    assert_eq!(second.scenario.fundamental.s0, carried.index);
    assert_eq!(second.scenario.strikes.s0, carried.index);
    assert_eq!(
        fresh_venue(&second.scenario).0.references().index(),
        carried.index
    );
    let m = run(&second);
    assert_eq!(
        m.run.start, start,
        "startT is the first run's final t, aligned"
    );
    assert_ne!(m.run.run_id, first.run.run_id);
    // And the second run hands on in turn, later.
    assert!(carry_of(&runs).t > start);
}

/// A declared start or `s0` wins over the carried one, with a warning.
#[test]
fn a_declared_start_or_s0_wins_over_the_carry() {
    let runs = runs_dir("declared");
    let configured = config(&runs, "a", 8, true).scenario;
    let carried = Carry {
        t: SimTime(configured.start.0 + 3_600_000_000_000),
        index: Decimal::from(1100),
        fundamental: Decimal::from(1100),
        preset: "seconds".to_owned(),
        identity: scenario_identity("seconds", &configured),
        windows: None,
    };
    carried.write(&runs.join(CARRY_FILE)).unwrap();
    let mut cfg = config(&runs, "a", 8, true);
    cfg.continuity.explicit_start = true;
    let (continued, warnings) = continue_from_carry(&mut cfg);
    assert_eq!(
        continued,
        Continued::Carried(carried.clone(), configured.start)
    );
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("start"), "{warnings:?}");
    assert_eq!(cfg.scenario.fundamental.s0, carried.index);
    let mut cfg = config(&runs, "a", 8, true);
    cfg.continuity.explicit_s0 = true;
    let (continued, warnings) = continue_from_carry(&mut cfg);
    assert_eq!(continued, Continued::Carried(carried.clone(), carried.t));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("s0"), "{warnings:?}");
    assert_eq!(cfg.scenario.fundamental.s0, Decimal::ONE_THOUSAND);
}

/// No carry, a corrupt one, or no `continue`: the run starts as configured.
#[test]
fn without_a_usable_carry_the_run_starts_as_configured() {
    let runs = runs_dir("fallback");
    let configured = config(&runs, "a", 8, true).scenario;
    let mut cfg = config(&runs, "a", 8, true);
    assert!(matches!(
        continue_from_carry(&mut cfg).0,
        Continued::Fallback(_)
    ));
    assert_eq!(cfg.scenario, configured);
    let id = scenario_identity("seconds", &configured);
    let carry = |t: &str, index: &str, preset: &str, identity: &str| {
        format!(
            r#"{{ "version": 2, "t": "{t}", "index": "{index}", "fundamental": "1000", "preset": "{preset}", "identity": "{identity}" }}"#
        )
    };
    let start = configured.start.0.to_string();
    for (text, reason) in [
        (String::new(), "corrupt"),
        ("{".to_owned(), "corrupt"),
        (
            r#"{ "version": 1, "t": "5", "index": "1000", "fundamental": "1000" }"#.to_owned(),
            "corrupt",
        ),
        (carry("x", "1000", "seconds", &id), "corrupt"),
        (carry(&start, "-1", "seconds", &id), "corrupt"),
        (" ".repeat(5000), "too large"),
        (carry(&start, "0.5", "seconds", &id), "implausible"),
        (carry(&start, "1000", "rm3_days", &id), "another scenario"),
        (carry(&start, "1000", "seconds", "0123"), "another scenario"),
    ] {
        std::fs::write(runs.join(CARRY_FILE), &text).unwrap();
        let mut cfg = config(&runs, "a", 8, true);
        let Continued::Fallback(why) = continue_from_carry(&mut cfg).0 else {
            panic!("{text}: not a fallback");
        };
        assert!(why.contains(reason), "{text}: {why}");
        assert_eq!(cfg.scenario, configured);
    }
    let good = Carry {
        t: SimTime(configured.start.0 + 1),
        index: Decimal::ONE_THOUSAND,
        fundamental: Decimal::ONE_THOUSAND,
        preset: "seconds".to_owned(),
        identity: id,
        windows: None,
    };
    good.write(&runs.join(CARRY_FILE)).unwrap();
    let mut cfg = config(&runs, "a", 8, false);
    assert!(matches!(
        continue_from_carry(&mut cfg).0,
        Continued::Fallback(_)
    ));
    assert_eq!(cfg.scenario, configured);
}

/// The carry reads back what was written, and the write leaves no
/// temporary file.
#[test]
fn the_carry_round_trips() {
    let runs = runs_dir("round");
    let c = Carry {
        t: SimTime(1_799_053_200_000_000_000),
        index: Decimal::new(987_654_321, 6),
        fundamental: Decimal::new(987_654_321, 6),
        preset: "seconds".to_owned(),
        identity: "0123456789abcdef".to_owned(),
        windows: None,
    };
    c.write(&runs.join(CARRY_FILE)).unwrap();
    assert_eq!(carry_of(&runs), c);
    let names: Vec<_> = std::fs::read_dir(&runs)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from(CARRY_FILE)]);
}

/// `start`, `s0` and `continue` in the configuration file.
#[test]
fn the_configuration_reads_start_s0_and_continue() {
    let json = |scenario: &str, extra: &str| {
        format!(
            r#"{{ "run_dir": "/tmp/x", "speed": "1", "runs_dir": "/tmp", {extra}
  "scenario": {{ "preset": "seconds", "seed": 7, "length": 60 {scenario} }},
  "gateway": {{ "secrets": {{ "100": "s3cr3t" }} }} }}"#
        )
    };
    let plain = parse_config(&json("", "")).unwrap();
    assert!(!plain.continuity.resume);
    assert!(!plain.continuity.explicit_start && !plain.continuity.explicit_s0);
    assert_eq!(plain.continuity.preset, "seconds");
    assert_eq!(
        plain.continuity.carry,
        Some(PathBuf::from("/tmp").join(CARRY_FILE))
    );
    assert_eq!(plain.scenario.start, RFullConfig::seconds(7, 60).start);
    assert_eq!(plain.scenario.fundamental.s0, Decimal::ONE_THOUSAND);
    let set = parse_config(&json(
        r#", "start": "1799053200000000000", "s0": "1012.25""#,
        r#""continue": true,"#,
    ))
    .unwrap();
    assert!(set.continuity.resume);
    assert!(set.continuity.explicit_start && set.continuity.explicit_s0);
    assert_eq!(set.scenario.start, SimTime(1_799_053_200_000_000_000));
    assert_eq!(set.scenario.fundamental.s0, Decimal::new(101_225, 2));
    for (scenario, extra, field) in [
        (r#", "start": "soon""#, "", "scenario.start"),
        (r#", "start": -1"#, "", "scenario.start"),
        (r#", "s0": "0""#, "", "scenario.s0"),
        (r#", "s0": 1000"#, "", "scenario.s0"),
        ("", r#""continue": "yes","#, "continue"),
    ] {
        assert_eq!(
            parse_config(&json(scenario, extra)).unwrap_err(),
            BadConfigFile(field)
        );
    }
    // The carry lives in the runs directory: no `continue` without one.
    let no_runs = json("", r#""continue": true,"#).replace(r#""runs_dir": "/tmp","#, "");
    assert_eq!(
        parse_config(&no_runs).unwrap_err(),
        BadConfigFile("continue")
    );
}
