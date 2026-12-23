//! R-M3, the X-M3 gate scenario (plan section 6; XM3-20b): items 1 to 4 on
//! the whole run, from agent flow alone. The whole run is a release test:
//! `make gate` runs it (`--ignored`); `make ci` runs the short run
//! directory test below.
//!
//! 1. Expiry and funding cycles end to end: every rule settles and rolls
//!    (34 daily, 4 weekly, 1 monthly and 1 quarterly rolls, 6 of which list
//!    a future),
//!    the expiry counts after each roll equal those at `t_0`, a funding
//!    with non-zero payments, a futures settlement and an option exercise
//!    on non-zero positions, a listing for each roll.
//! 2. Identical hashes across architectures: the stored input and output
//!    hashes, checked by both CI jobs.
//! 3. Replay equals live, also through `xynthex replay <run-dir>`.
//! 4. The ledger sums to zero after every input, every ECON 10.2 cause
//!    outside liquidation occurs, and the journal replayed equals the final
//!    balances.
//! 5. The two liquidation variants (XM3-20c): the path of XM3-04, its
//!    cover, and their stored hashes.
//!
//! Every gate test is in this one binary, so `make gate` runs them in
//! parallel.

use std::collections::BTreeSet;
use xynthex_core::calendar::Rule;
use xynthex_core::ledger::{Cause, replay_journal};
use xynthex_driver::scheduler::{Afap, RunEnd};
use xynthex_scenarios::rfull::{RFullConfig, replay, run_with_mode};

fn hex(h: &[u8]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
#[ignore = "release gate: make gate"]
fn rm3_meets_gate_items_1_to_4() {
    let cfg = RFullConfig::rm3(7);
    cfg.validate().unwrap();
    let live = run_with_mode(&cfg, &mut Afap, true);
    assert_eq!(live.cycles.fatal, None);
    assert!(matches!(
        live.results.as_ref().map(|r| &r.end),
        Some(RunEnd::Stopped { .. })
    ));
    assert_eq!(live.noise_late, 0);

    // Item 1: every rule settles and rolls; the counts stay those of t_0.
    let start = live.cycles.at_start.expect("a grid at t_0");
    assert_eq!(start, (8, 5), "ECON 3.6: 8 option expiries and 5 futures");
    let rules: BTreeSet<String> = live
        .cycles
        .rolls
        .iter()
        .map(|(r, _, _)| format!("{r:?}"))
        .collect();
    for rule in [Rule::Daily, Rule::Weekly, Rule::Monthly, Rule::Quarterly] {
        assert!(
            rules.contains(&format!("{rule:?}")),
            "{rule:?} never rolled"
        );
    }
    for (rule, _, after) in &live.cycles.rolls {
        assert_eq!(*after, start, "counts after a {rule:?} roll");
    }
    // Each roll by the rule of its settled date: every date of 2027-03-23
    // to 2027-05-01 that settles, the shared 2027-03-26 belonging to the
    // quarterly rule (ECON 3.8).
    let count = |rule: Rule| {
        live.cycles
            .rolls
            .iter()
            .filter(|(r, _, _)| format!("{r:?}") == format!("{rule:?}"))
            .count()
    };
    assert_eq!(
        [
            count(Rule::Daily),
            count(Rule::Weekly),
            count(Rule::Monthly),
            count(Rule::Quarterly)
        ],
        [34, 4, 1, 1]
    );
    assert_eq!(
        live.cycles
            .rolls
            .iter()
            .filter(|(_, future, _)| *future)
            .count(),
        6,
        "rolls that list a future"
    );
    // Each roll lists its expiry: a date after the settled one, the one
    // option date the grid has after the roll and did not have before (the
    // settled date leaves); a listed future is a date after it too, and in
    // the grid's futures.
    assert_eq!(live.cycles.records.len(), live.cycles.rolls.len());
    let mut before = live.cycles.start_days.clone();
    for (record, options, futures) in &live.cycles.records {
        assert!(record.option.day > record.settled, "{record:?}");
        let new: Vec<i64> = options
            .iter()
            .copied()
            .filter(|d| !before.contains(d))
            .collect();
        assert_eq!(new, vec![record.option.day], "{record:?}");
        assert!(!options.contains(&record.settled), "{record:?}");
        before.clone_from(options);
        if let Some(f) = &record.future {
            assert!(f.day > record.settled, "{record:?}");
            assert!(futures.contains(&f.day), "{record:?}");
        }
    }
    let journal = live.venue.exchange().ledger().journal();
    // Item 4: every ECON 10.2 cause outside liquidation, from agent flow.
    for cause in [
        Cause::Endowment,
        Cause::SpotTrade,
        Cause::Premium,
        Cause::Fee,
        Cause::Rebate,
        Cause::Realise,
        Cause::Funding,
        Cause::Exercise,
        Cause::FuturesSettlement,
    ] {
        assert!(
            journal.iter().any(|e| e.cause == cause && e.amount > 0),
            "no {cause:?} with a non-zero amount"
        );
    }
    // XM3-07: strike refresh only adds, within a bound.
    let refreshed = live.venue.grid_state().unwrap().refresh_series;
    assert!(refreshed <= 2 * 64 * 40, "{refreshed} refresh series");

    // Item 4: the ledger sums to zero after every input (checked by the
    // host) and the journal rebuilds it.
    assert_eq!(live.cycles.zero_sum_checks, live.counts.inputs);
    assert_eq!(live.cycles.zero_sum_broken, None);
    let ledger = live.venue.exchange().ledger();
    ledger.check_zero_sum().unwrap();
    // Accounts that never moved (the empty `INSURANCE`) have no entry.
    let mut balances = ledger.balances();
    balances.retain(|_, b| *b != [0, 0]);
    assert_eq!(replay_journal(journal).unwrap(), balances);

    // Item 3: replay equals live.
    let recorded = live.recorded.as_ref().expect("recorded inputs");
    let replayed = replay(&cfg, recorded).unwrap();
    assert_eq!(replayed.output_hash, live.tape.output_hash);
    // And the whole run through `xynthex replay <run-dir>`, in a temporary
    // directory removed afterwards.
    let dir = support::RunDir::new("rm3-gate-run-dir");
    xynthex_scenarios::run_files::write_rfull_run(
        &dir,
        &cfg,
        &live,
        xynthex_scenarios::run_files::fingerprint_input(),
    )
    .unwrap();
    let out = support::fingerprint_guard(
        std::process::Command::new(env!("CARGO_BIN_EXE_xynthex"))
            .arg("replay")
            .arg(&dir)
            .output()
            .unwrap(),
    );
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&hex(&live.tape.output_hash)),
        "{out:?}"
    );

    // The relation arbitrageur's executions per relation at the scenario's
    // real `tau = 0`, reported, not gated (plan section 6): zero is a
    // legitimate result in a market quoted around fair.
    let report = live.relations.as_ref().expect("a relation report");
    println!("R-M3 relations at tau 0: {report:?}");
    assert!(!report.stuck);

    // Item 2: the stored hashes, equal on x86_64 Linux and aarch64 macOS.
    assert_eq!(
        (hex(&live.tape.input_hash), hex(&live.tape.output_hash)),
        (GOLDEN_INPUT.to_owned(), GOLDEN_OUTPUT.to_owned())
    );
}

const GOLDEN_INPUT: &str = "56580bd17e3e052fcb5584705de00a302e8278b91e922f4a0efb6142bc00a15f";
const GOLDEN_OUTPUT: &str = "9f513556c4896bd6ab44672e1e5cc097e6cdda2de2a3c29c87dcca5d34c7045a";

/// Gate item 3 through the command: a short R-M3 (two compressed days, a
/// daily roll) and a shortened R-FULL are written as run directories,
/// decode to their configurations, and `xynthex replay` replays each to
/// its stored hash. An altered R-FULL block is refused.
#[test]
fn rm3_and_rfull_run_directories_replay_through_the_command() {
    use xynthex_scenarios::run_files::{
        RunFileError, fingerprint_input, replay_rfull_dir, rfull_config_of, write_rfull_run,
    };
    for (name, cfg) in [
        ("rm3", RFullConfig::rm3_days(7, 2)),
        ("rfull", RFullConfig::seconds(7, 3)),
    ] {
        let live = run_with_mode(&cfg, &mut Afap, true);
        let dir = support::RunDir::new(&format!("{name}-run-dir"));
        let manifest = write_rfull_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
        assert_eq!(rfull_config_of(&manifest).unwrap(), cfg);
        let replayed = replay_rfull_dir(&dir, &fingerprint_input()).unwrap();
        assert_eq!(replayed.output_hash, live.tape.output_hash);
        let out = support::fingerprint_guard(
            std::process::Command::new(env!("CARGO_BIN_EXE_xynthex"))
                .arg("replay")
                .arg(&dir)
                .output()
                .unwrap(),
        );
        assert!(out.status.success(), "{out:?}");
        // XM5-07: the AFAP run directory names its execution in `diag/`.
        let diag = std::fs::read_to_string(dir.join("diag").join("driver.jsonl")).unwrap();
        let first: serde_json::Value = serde_json::from_str(diag.lines().next().unwrap()).unwrap();
        assert_eq!(first["kind"], "execution", "{first}");
        // XM5-07: `xynthex resim` runs the scenario again from the manifest
        // and regenerates both hashes (CORE 10.3, 11 item 2).
        let out = support::fingerprint_guard(
            std::process::Command::new(env!("CARGO_BIN_EXE_xynthex"))
                .arg("resim")
                .arg(&dir)
                .output()
                .unwrap(),
        );
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!(
                "resim ok: input hash {}, output hash {}",
                hex(&live.tape.input_hash),
                hex(&live.tape.output_hash)
            )
        );
        let mut altered = manifest.clone();
        altered.agents.version = 9;
        assert!(matches!(
            rfull_config_of(&altered),
            Err(RunFileError::ConfigSchema {
                block: "agents",
                ..
            })
        ));
    }
}

/// Every decoded R-FULL field is validated before a constructor of the run
/// sees it (CORE 10.2): manifests with a funding interval the
/// premium interval does not divide, a zero TWAP window, or a relation
/// package of zero are refused, typed, and never panic a replay.
#[test]
fn out_of_domain_rfull_fields_are_refused_typed() {
    use xynthex_scenarios::run_files::{
        RunFileError, fingerprint_input, rfull_config_of, rfull_manifest,
    };
    let refused = |cfg: &RFullConfig| {
        let m = rfull_manifest(cfg, fingerprint_input()).unwrap();
        rfull_config_of(&m)
    };
    let mut cfg = RFullConfig::rm3_days(7, 2);
    cfg.premium_interval = xynthex_types::SimDuration(2_000_000_000);
    assert_eq!(
        refused(&cfg),
        Err(RunFileError::InvalidConfig { field: "funding" })
    );
    let mut cfg = RFullConfig::rm3_days(7, 2);
    cfg.window = xynthex_types::SimDuration(0);
    assert_eq!(
        refused(&cfg),
        Err(RunFileError::InvalidConfig {
            field: "calendar, window or strikes"
        })
    );
    let mut cfg = RFullConfig::rm3_days(7, 2);
    if let Some(p) = cfg.relation_arb.as_mut() {
        p.package = rust_decimal::Decimal::ZERO;
    }
    assert_eq!(
        refused(&cfg),
        Err(RunFileError::InvalidConfig {
            field: "relation_arb.package"
        })
    );
    // And the valid one round trips.
    let cfg = RFullConfig::rm3_days(7, 2);
    assert_eq!(refused(&cfg), Ok(cfg));
}

/// Values that would panic or run unbounded are refused,
/// typed: a zero calendar day, spans that overflow the clock, and sizes
/// beyond the bounds.
#[test]
fn unbounded_or_overflowing_rfull_fields_are_refused() {
    use xynthex_types::{SimDuration, SimTime};
    let base = RFullConfig::rm3_days(7, 2);
    let liq = RFullConfig::rm3_liquidation(6, true);
    let levered = liq.levered.unwrap();
    let cases: Vec<(RFullConfig, &str)> = vec![
        (
            RFullConfig {
                levered: Some(xynthex_scenarios::rfull::Levered { lots: 0, ..levered }),
                ..liq.clone()
            },
            "levered.lots",
        ),
        (
            RFullConfig {
                levered: Some(xynthex_scenarios::rfull::Levered {
                    orders: 0,
                    ..levered
                }),
                ..liq.clone()
            },
            "levered.orders",
        ),
        (
            RFullConfig {
                calendar: xynthex_core::calendar::Calendar {
                    day: SimDuration(0),
                    ..base.calendar
                },
                ..base.clone()
            },
            "calendar",
        ),
        (
            RFullConfig {
                measured: SimDuration(u64::MAX),
                ..base.clone()
            },
            "measured",
        ),
        (
            RFullConfig {
                warm_up: SimDuration(u64::MAX),
                ..base.clone()
            },
            "warm_up",
        ),
        (
            RFullConfig {
                start: SimTime(u64::MAX - 1),
                ..base.clone()
            },
            "start",
        ),
        (
            RFullConfig {
                ladder: xynthex_agents::market_maker::Ladder {
                    levels: 100_000,
                    step: 1,
                },
                ..base.clone()
            },
            "ladder",
        ),
        (
            RFullConfig {
                extra_feeds: 10_000,
                ..base.clone()
            },
            "extra_feeds",
        ),
        (
            RFullConfig {
                latency_agents: 100_000,
                ..base.clone()
            },
            "latency_agents",
        ),
        (
            RFullConfig {
                noise_traders: 1_000_000,
                ..base.clone()
            },
            "noise_traders",
        ),
        (
            RFullConfig {
                requote_interval: SimDuration(1),
                ..base.clone()
            },
            "requote_interval",
        ),
    ];
    use xynthex_scenarios::run_files::{
        RunFileError, fingerprint_input, rfull_config_of, rfull_manifest,
    };
    for (cfg, field) in cases {
        assert_eq!(cfg.validate(), Err(field));
        // Through a manifest with a valid hash: refused, typed, no panic.
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(
            rfull_config_of(&m),
            Err(RunFileError::InvalidConfig { field })
        );
    }
}

/// XM3-20c: R-FULL run files at version 2 record the margin rule, `liq.*`,
/// the fund, the declared fundamental and the leveraged account: a
/// liquidation variant round trips. A version 1 manifest (no risk record,
/// no leveraged account) still reads, as the M2 rule with neither.
#[test]
fn rfull_versions_2_and_3_round_trip_and_version_1_still_reads() {
    use xynthex_scenarios::run_files::{fingerprint_input, rfull_config_of, rfull_manifest};
    use xynthex_types::xenc::to_bytes;
    let cfg = RFullConfig::rm3_liquidation(6, false);
    let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(m.initial_config.version, 4);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    // XM3-20d: the relation variant's noise focus, at version 3.
    let cfg = RFullConfig::rm3_relations(7);
    let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);

    let cfg = RFullConfig::rm3_days(7, 2);
    let mut m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
    // Down to version 1: the M2 risk record leaves the initial config, the
    // absent leveraged account and noise focus (two zero bytes) the agents
    // block.
    let margin = fingerprint_input()
        .core_set
        .as_slice()
        .iter()
        .find(|c| c.name == "margin-rs")
        .cloned()
        .unwrap();
    let mut risk = to_bytes(&"xynthex-m2/1".to_owned()).unwrap();
    risk.extend(to_bytes(&margin.version).unwrap());
    risk.extend(to_bytes(&margin.checksum).unwrap());
    risk.extend([0, 0, 0]);
    // XM4-07b: down to version 3 first, the empty external list (a zero
    // `u32` length) leaves the initial config; version 3 still reads.
    assert_eq!(m.initial_config.version, 4);
    let initial = &mut m.initial_config.bytes;
    assert!(initial.ends_with(&[0, 0, 0, 0]));
    initial.truncate(initial.len() - 4);
    for b in [&mut m.initial_config, &mut m.agents, &mut m.fundamental] {
        b.version = 3;
    }
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    let initial = &mut m.initial_config.bytes;
    assert!(initial.ends_with(&risk));
    initial.truncate(initial.len() - risk.len());
    assert_eq!(m.agents.bytes.pop(), Some(0));
    assert_eq!(m.agents.bytes.pop(), Some(0));
    for b in [&mut m.initial_config, &mut m.agents, &mut m.fundamental] {
        b.version = 1;
    }
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
}

// ---- Item 5: the two liquidation variants (XM3-20c) ----

/// The records of `account` alone, by its id.
fn records_of(
    live: &xynthex_scenarios::rfull::RFullRun,
    account: xynthex_types::AccountId,
) -> Vec<xynthex_core::liquidation::LiquidationRecord> {
    use xynthex_core::liquidation::LiquidationRecord as R;
    live.cycles
        .liquidations
        .iter()
        .filter(|r| match r {
            R::Due(accounts) => accounts.contains(&account),
            R::Started(v) => v.account == account,
            R::Plan { account: a, .. }
            | R::Ended { account: a, .. }
            | R::Earmark { account: a, .. } => *a == account,
            R::Adl(a) => a.account == account,
        })
        .cloned()
        .collect()
}

/// Expected amounts of a variant, in cash quanta.
struct Expected {
    draw: i128,
    fund_left: i128,
    hashes: (&'static str, &'static str),
}

fn variant(covered: bool, expected: &Expected) {
    let cfg = RFullConfig::rm3_liquidation(6, covered);
    let name = if covered { "rm3-covered" } else { "rm3-adl" };
    variant_of(&cfg, name, covered, expected);
}

fn variant_of(cfg: &RFullConfig, name: &str, covered: bool, expected: &Expected) {
    use xynthex_core::ledger::{Asset, LedgerAccount};
    use xynthex_core::liquidation::{LiquidationRecord as R, Outcome};
    use xynthex_scenarios::rfull::LEVERED;
    use xynthex_scenarios::run_files::{fingerprint_input, write_rfull_run};
    use xynthex_types::AccountId;
    cfg.validate().unwrap();
    let live = run_with_mode(cfg, &mut Afap, true);
    assert_eq!(live.cycles.fatal, None);
    assert_eq!(live.cycles.zero_sum_checks, live.counts.inputs);
    assert_eq!(live.cycles.zero_sum_broken, None);
    let account = AccountId(LEVERED);
    let mine = records_of(&live, account);
    // Trigger, then phase 1 cancels the account's resting order with reason
    // `Liquidation`, then a pass that starts bankrupt.
    assert!(matches!(mine[0], R::Due(_)), "{mine:?}");
    let rest = live.cycles.levered_orders[0];
    assert!(
        live.cycles.liquidation_cancels.contains(&rest),
        "the resting order was not cancelled"
    );
    assert!(
        mine.iter()
            .any(|r| matches!(r, R::Started(v) if v.equity < 0)),
        "never bankrupt: {mine:?}"
    );
    // The covered plan sends orders that fill; the second's stops at its
    // budget (the 1 USDC fund) before any level, and ADL runs.
    assert!(mine.iter().any(|r| matches!(
        r,
        R::Plan { orders, .. } if orders.is_empty() != covered
    )));
    let ledger = live.venue.exchange().ledger();
    let journal = ledger.journal();
    let me = LedgerAccount::Participant(account);
    if covered {
        assert!(
            journal
                .iter()
                .any(|e| e.cause == Cause::Realise && (e.debit == me || e.credit == me)),
            "no plan fill realised"
        );
    }
    // The residual deficit and its cover: one draw for the account.
    let draws: Vec<i128> = journal
        .iter()
        .filter(|e| e.cause == Cause::InsuranceDraw && e.credit == me)
        .map(|e| e.amount)
        .collect();
    assert_eq!(draws, vec![expected.draw]);
    let fund = ledger
        .balance(LedgerAccount::Insurance, Asset::Quote)
        .unwrap();
    let endowment = cfg.fund.unwrap().endowment;
    assert_eq!(fund, expected.fund_left);
    assert_eq!(fund, endowment - expected.draw);
    // Flat, with no cash left and no debt.
    assert!(
        ledger
            .positions()
            .iter()
            .all(|((a, _), p)| *a != account || p.q == 0)
    );
    assert_eq!(ledger.balance(me, Asset::Quote).unwrap(), 0);
    let outcome = mine.iter().rev().find_map(|r| match r {
        R::Ended { outcome, .. } => Some(*outcome),
        _ => None,
    });
    if covered {
        assert_eq!(outcome, Some(Outcome::ClosedCovered));
    } else {
        assert_eq!(outcome, Some(Outcome::ClosedByAdl));
        assert!(
            journal
                .iter()
                .any(|e| e.cause == Cause::Adl && (e.debit == me || e.credit == me))
        );
        let adl = mine
            .iter()
            .find_map(|r| match r {
                R::Adl(a) => Some(a.clone()),
                _ => None,
            })
            .expect("an ADL record");
        // The whole position closes against its counterparties in rank
        // order, fully allocated within the cap: Y = Y' and Y' <= 0.10 N.
        let lots: u64 = adl.lines.iter().map(|l| l.lots.0).sum();
        assert_eq!(lots, 100, "{adl:?}");
        for (k, l) in adl.lines.iter().enumerate() {
            assert_eq!(l.rank, u32::try_from(k).unwrap());
            assert_ne!(l.counterparty, account);
        }
        assert_eq!(adl.y, adl.y_prime);
        assert!(adl.y_prime * 10 <= adl.n, "{adl:?}");
        // The fund drawn whole is the part the shortfall left after ADL.
        assert_eq!(expected.draw, endowment);
    }
    ledger.check_zero_sum().unwrap();
    // Replay equals live through the command, on a temporary directory.
    let dir = support::RunDir::new(name);
    write_rfull_run(&dir, cfg, &live, fingerprint_input()).unwrap();
    let out = support::fingerprint_guard(
        std::process::Command::new(env!("CARGO_BIN_EXE_xynthex"))
            .arg("replay")
            .arg(&dir)
            .output()
            .unwrap(),
    );
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&hex(&live.tape.output_hash)),
        "{out:?}"
    );
    assert_eq!(
        (hex(&live.tape.input_hash), hex(&live.tape.output_hash)),
        (expected.hashes.0.to_owned(), expected.hashes.1.to_owned())
    );
}

#[test]
#[ignore = "release gate: make gate"]
fn item_5_the_fund_covers_the_first_variant() {
    variant(true, &COVERED);
}

#[test]
#[ignore = "release gate: make gate"]
fn item_5_the_second_variant_reaches_adl() {
    variant(false, &ADL);
}

/// The third variant (XM4-00): the covered variant under the scenario
/// rule, 7 compressed days.
#[test]
#[ignore = "release gate: make gate"]
fn item_5_the_third_variant_under_the_scenario_rule() {
    let cfg = RFullConfig::rm3_liquidation_pm(6);
    assert_eq!(cfg.margin_rule.id(), "xynthex-scenario-pm/1");
    variant_of(&cfg, "rm3-pm", true, &PM);
}

/// The release comparison (`make gate-slow`, `docs/ci.md`; not in the
/// per-pipeline gate, about half an hour): the third variant with every
/// scenario figure from margin-rs gives the pinned hashes of the fast path.
#[test]
#[ignore = "slow release comparison: make gate-slow"]
fn slow_the_third_variant_from_margin_rs_alone() {
    use xynthex_scenarios::rfull::{HostOptions, run_with_options};
    let cfg = RFullConfig::rm3_liquidation_pm(6);
    let live = run_with_options(&cfg, &mut Afap, false, HostOptions::MARGIN_RS);
    assert_eq!(live.cycles.fatal, None);
    assert_eq!(
        (hex(&live.tape.input_hash), hex(&live.tape.output_hash)),
        (PM.hashes.0.to_owned(), PM.hashes.1.to_owned())
    );
}

const PM: Expected = Expected {
    // The same draw as the first variant: the same jump, and the plan
    // closes against the same books.
    draw: 5_879_833_767,
    fund_left: 994_120_166_233,
    hashes: (
        "7fab696189b7858aa8d608dc26620e9b457720a4532f9c7cbcae9698fb650e54",
        "9c9fb00f5021ffd7c3a051203453f29777ecb645dd715d0f37ad1287c273a35f",
    ),
};

const COVERED: Expected = Expected {
    // 5,879.833767 USDC drawn from the 1,000,000 of the fund.
    draw: 5_879_833_767,
    fund_left: 994_120_166_233,
    hashes: (
        "9672852c41f4b07cced6413dae9b844f17a62c0bfbfb32f82facd59c3b6d071c",
        "cba51c479a008b49fb5c0337bf21609d1b290b9f8f7b15d855544056db1f7bb8",
    ),
};
const ADL: Expected = Expected {
    // The whole 1 USDC fund, `X - Y`, drawn after the closes.
    draw: 1_000_000,
    fund_left: 0,
    hashes: (
        "1f2a5a6ab6640dc05a103d0f1168388dc8e51ebf80391f30bac8e35ec99f3fe0",
        "9d3c7d44c640af5cc9ef88d8d23b891bce2e159c42de020f0228e71218eabf25",
    ),
};

#[path = "support/mod.rs"]
mod support;

/// An insurance endowment beyond `FundParams::MAX_ENDOWMENT`
/// is refused, typed, on the R-FULL path (it would overflow `EXTERNAL`).
#[test]
fn an_endowment_beyond_the_bound_is_refused() {
    use xynthex_core::liquidation::FundParams;
    use xynthex_scenarios::run_files::{
        RunFileError, fingerprint_input, rfull_config_of, rfull_manifest,
    };
    let mut cfg = RFullConfig::rm3_liquidation(6, true);
    cfg.fund = Some(FundParams {
        endowment: i128::MAX,
        max_shift: cfg.fund.unwrap().max_shift,
    });
    assert_eq!(cfg.validate(), Err("insurance.endowment_usdc"));
    let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(
        rfull_config_of(&m),
        Err(RunFileError::InvalidConfig {
            field: "insurance.endowment_usdc"
        })
    );
    cfg.fund = Some(FundParams {
        endowment: FundParams::MAX_ENDOWMENT,
        max_shift: cfg.fund.unwrap().max_shift,
    });
    cfg.validate().unwrap();
}

/// XM3-20d: the relation variant, a bounded mispricing of the near future
/// (`RFullConfig::rm3_relations`). Its executions per relation are
/// reported, not gated (seed 7: the calendar starts 4 packages and
/// executes 2); the run's hashes are stored like R-M3's.
#[test]
#[ignore = "release gate: make gate"]
fn the_relation_variant_reports_its_executions() {
    let cfg = RFullConfig::rm3_relations(7);
    let live = run_with_mode(&cfg, &mut Afap, true);
    assert_eq!(live.cycles.fatal, None);
    assert_eq!(live.cycles.zero_sum_broken, None);
    let report = live.relations.as_ref().expect("a relation report");
    println!("R-M3 relation variant: {report:?}");
    assert!(!report.stuck);
    // The mechanism: at least one calendar package executed with both legs
    // (the counts themselves are reported, not gated).
    let calendar = report
        .relations
        .get(&xynthex_agents::relation_arb::Relation::Calendar)
        .copied()
        .unwrap_or_default();
    assert!(calendar.executed >= 1, "{report:?}");
    // The mispricing: the near future's bid ends above every later future's
    // ask, by less than the 2 % skew bound.
    let router = live.venue.exchange().exchange().router();
    let top = |id: u32| {
        let slot = router.slot(xynthex_types::InstrumentId(id)).unwrap();
        (slot.book.best_bid(), slot.book.best_ask())
    };
    let near_bid = top(1).0.expect("a near-future bid").0;
    for far in 2..=5 {
        let ask = top(far).1.expect("a later future's ask").0;
        assert!(
            near_bid > ask,
            "near bid {near_bid} not above {far}'s ask {ask}"
        );
        assert!(
            near_bid * 100 < ask * 102,
            "near bid {near_bid} beyond the 2 % bound over {ask}"
        );
    }
    let recorded = live.recorded.as_ref().unwrap();
    assert_eq!(
        replay(&cfg, recorded).unwrap().output_hash,
        live.tape.output_hash
    );
    assert_eq!(
        (hex(&live.tape.input_hash), hex(&live.tape.output_hash)),
        (RELATIONS.0.to_owned(), RELATIONS.1.to_owned())
    );
}

const RELATIONS: (&str, &str) = (
    "381c3d997bea203562a9fefbdf0e5067e6233cda84a328b93c9d9624c363ba5b",
    "8c37d85e0c87f02fe7c11c31d48b6bcaf770a489f02c14c091d8c70c5e24ba2a",
);

/// Rule in 20d: the version 3 noise focus is validated on decode, so
/// out-of-domain values are refused, typed, before the run is built.
#[test]
fn an_out_of_domain_noise_focus_is_refused() {
    use xynthex_scenarios::rfull::NoiseFocus;
    use xynthex_scenarios::run_files::{
        RunFileError, fingerprint_input, rfull_config_of, rfull_manifest,
    };
    let base = RFullConfig::rm3_relations(7);
    let focus = base.noise_focus.unwrap();
    for bad in [
        NoiseFocus {
            buy_per_mille: 1_001,
            ..focus
        },
        NoiseFocus {
            max_lots: 0,
            ..focus
        },
        NoiseFocus {
            maker_skew: rust_decimal::Decimal::ONE,
            ..focus
        },
        NoiseFocus {
            maker_limit: 0,
            ..focus
        },
    ] {
        let cfg = RFullConfig {
            noise_focus: Some(bad),
            ..base.clone()
        };
        assert_eq!(cfg.validate(), Err("noise_focus"));
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(
            rfull_config_of(&m),
            Err(RunFileError::InvalidConfig {
                field: "noise_focus"
            })
        );
    }
    // Not a linear book of the listing at the start (XM5-11 generalised the
    // focus to any linear book): no maker would skew.
    for id in [7_u32, 100, 646, 100_000] {
        let cfg = RFullConfig {
            noise_focus: Some(NoiseFocus {
                instrument: xynthex_types::InstrumentId(id),
                ..focus
            }),
            ..base.clone()
        };
        assert_eq!(cfg.validate(), Err("noise_focus.instrument"));
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(
            rfull_config_of(&m),
            Err(RunFileError::InvalidConfig {
                field: "noise_focus.instrument"
            })
        );
    }
}

// ---- XM4-09: the hub's book replica against the core (I14) ----

/// Each input's outputs, as the driver sent them to the hub.
#[derive(Default)]
struct HubCommitted(
    Vec<(
        u64,
        xynthex_types::SimTime,
        Vec<xynthex_scenarios::rm2::Out>,
    )>,
);

impl xynthex_driver::scheduler::HubSink<xynthex_scenarios::rm2::Out> for HubCommitted {
    fn dispatched(
        &mut self,
        _trace: xynthex_driver::scheduler::Trace,
        _seq: u64,
    ) -> Result<(), xynthex_driver::scheduler::HubGone> {
        Ok(())
    }
    fn committed(
        &mut self,
        seq: u64,
        t: xynthex_types::SimTime,
        outputs: &[xynthex_scenarios::rm2::Out],
    ) -> Result<(), xynthex_driver::scheduler::HubGone> {
        self.0.push((seq, t, outputs.to_vec()));
        Ok(())
    }
    fn sealed(
        &mut self,
        _results: &xynthex_driver::scheduler::RunResults,
    ) -> Result<(), xynthex_driver::scheduler::HubGone> {
        Ok(())
    }
}

/// The books of `ids` (every slot when `None`) as the core holds them.
fn hub_core_levels(
    venue: &xynthex_core::venue::Venue,
    ids: Option<&std::collections::BTreeSet<xynthex_types::InstrumentId>>,
) -> xynthex_gateway::replica::Levels {
    let router = venue.exchange().exchange().router();
    let mut core = xynthex_gateway::replica::Levels::new();
    let all: Vec<xynthex_types::InstrumentId> = match ids {
        Some(ids) => ids.iter().copied().collect(),
        None => (0..4_096).map(xynthex_types::InstrumentId).collect(),
    };
    for id in all {
        if let Some(slot) = router.slot(id) {
            for (side, price, qty) in slot.book.levels().unwrap() {
                core.insert((id, side, price), qty);
            }
        }
    }
    core
}

/// Pass one runs `cfg` and keeps the notices; pass two feeds them to a
/// fresh hub while a fresh venue applies the taped inputs, and compares
/// the replica with the core after every input: every book when `full`,
/// otherwise the books an input touched (a level delta or a listing) after
/// each input and every book every 500 inputs and at the end.
fn replica_differential(cfg: &RFullConfig, full: bool) -> usize {
    use xynthex_core::outputs::CoreOutput;
    use xynthex_core::venue::VenueOutput;
    use xynthex_scenarios::rfull::{HostOptions, fresh_venue, run_with_hub};
    let mut sink = HubCommitted::default();
    let live = run_with_hub(cfg, &mut Afap, true, HostOptions::BENCH, &mut sink);
    let recorded = live.recorded.expect("recorded inputs");
    assert_eq!(sink.0.len(), recorded.len());
    let (mut venue, mut setter) = fresh_venue(cfg);
    let mut hub = xynthex_gateway::hub::Hub::without_sessions();
    for ((seq, key, input), (hub_seq, t, outputs)) in recorded.iter().zip(&sink.0) {
        assert_eq!(seq, hub_seq);
        setter.set(key.t).unwrap();
        let _ = venue.apply(xynthex_types::Seq(*seq), key.t, input);
        hub.on_notice(&xynthex_driver::scheduler::HubNotice::Committed {
            seq: *seq,
            t: *t,
            outputs: outputs.clone(),
        });
        let check_all = full || seq % 500 == 0 || *seq == recorded.len() as u64;
        let core = if check_all {
            hub_core_levels(&venue, None)
        } else {
            let touched = outputs
                .iter()
                .filter_map(|o| match &o.0 {
                    VenueOutput::Core(CoreOutput::Level(d)) => Some(d.instrument),
                    VenueOutput::Listed(s, ..) => Some(s.spec().id),
                    _ => None,
                })
                .collect();
            let core = hub_core_levels(&venue, Some(&touched));
            // Compare the touched books only: the replica's other books
            // are checked at the next full comparison.
            assert_eq!(
                hub.replica_differs_on(&core, &touched),
                None,
                "at seq {seq}"
            );
            continue;
        };
        assert_eq!(hub.replica_differs_from(&core), None, "at seq {seq}");
    }
    assert_eq!(hub.fault(), None);
    recorded.len()
}

/// I14 through rolls: R-M3's first two compressed days (listings, rolls,
/// strike refreshes, released books), every book after every input.
#[test]
#[ignore = "release gate: make gate"]
fn xm4_09_the_hub_replica_equals_the_core_books_through_rolls() {
    assert!(replica_differential(&RFullConfig::rm3_days(7, 2), true) > 1_000);
}

/// I14 through a liquidation (review F5): the covered variant's first seven
/// compressed days (the plan's orders, the cancels of the account's resting
/// order, the closes), the touched books after every input and every book
/// every 500 inputs.
#[test]
#[ignore = "release gate: make gate"]
fn xm4_09_the_hub_replica_equals_the_core_books_through_a_liquidation() {
    let mut cfg = RFullConfig::rm3_liquidation(6, true);
    cfg.measured = xynthex_types::SimDuration(7 * xynthex_scenarios::rfull::RM3_DAY.0);
    assert!(replica_differential(&cfg, false) > 1_000);
}

/// XM4-09d with the live session path: a live liquidation of an external
/// account with a session open (release gate, in this binary so that
/// `make gate` runs it).
#[path = "support/live_liquidation.rs"]
mod live_liquidation;

/// XM4-11b end to end: the live liquidation with a FIX session open on the
/// account (release gate, in this binary so that `make gate` runs it).
#[path = "support/fix_live_liquidation.rs"]
mod fix_live_liquidation;

/// XM4-12 end to end: the instrument list over R-M3's lifecycle through the
/// production `ViewSource` (release gate, in this binary).
#[path = "support/fix_definitions.rs"]
mod fix_definitions;

/// XM4-20 part A: the R-M4 checks (release gate, in this binary).
#[path = "support/rm4_gate.rs"]
mod rm4_gate;

/// XM4-20, gate item 9: the external SBE client (release gate).
#[path = "support/rm4_sbe.rs"]
mod rm4_sbe;

/// The WS client model, for the R-M4 observer neutrality (item 4).
#[path = "support/ws_client.rs"]
mod ws_client;
