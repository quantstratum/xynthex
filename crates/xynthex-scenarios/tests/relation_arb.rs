//! The XM3-17 relation arbitrageur in R-M2: opt-in, deterministic, and
//! replay equals live with it on.

use std::collections::BTreeSet;
use xynthex_agents::relation_arb::{RelArbParams, Relation};
use xynthex_driver::scheduler::RunEnd;
use xynthex_scenarios::hash;
use xynthex_scenarios::rm2::{RELARB, Rm2Config, agents, replay, run};
use xynthex_scenarios::run_files::{config_of, fingerprint_input, replay_run_dir, write_run};
use xynthex_types::{AgentId, Decimal, InstrumentId, SimDuration};

#[path = "support/mod.rs"]
mod support;

/// R-M2 short with the relation arbitrageur on every relation. Its `tau`
/// is far below zero so that it trades whatever the books: the run
/// exercises packages, held positions and the expiry of the chain and the
/// future at 15 minutes, not profitability.
fn with_relations(seed: u64) -> Rm2Config {
    let mut cfg = Rm2Config::short(seed);
    cfg.relation_arb = Some(RelArbParams {
        tau: Decimal::from(-1_000),
        package: Decimal::ONE,
        deadline: SimDuration::from_millis(500).unwrap(),
        option_cap: Decimal::new(125, 3),
        funding_interval: cfg.funding,
        basis_intervals: 3,
        unwind_retries: 100,
        scan_interval: SimDuration(0),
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
    });
    cfg
}

#[test]
fn it_is_off_by_default() {
    let cfg = Rm2Config::short(7);
    assert!(cfg.relation_arb.is_none());
    assert!(
        agents(&cfg)
            .iter()
            .all(|(a, _, _)| *a != AgentId(RELARB.get()))
    );
    let on = with_relations(7);
    assert!(
        agents(&on)
            .iter()
            .any(|(a, acc, d)| *a == AgentId(RELARB.get())
                && *acc == RELARB
                && d.kind == "relation_arbitrageur")
    );
}

#[test]
fn it_trades_and_replay_equals_live() {
    let cfg = with_relations(7);
    let live = run(&cfg);
    let results = live.tape.sealed.as_ref().expect("sealed");
    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    live.venue.exchange().ledger().check_zero_sum().unwrap();
    let rel = live.relation_arb.as_ref().expect("relation arbitrageur");
    assert!(!rel.records().is_empty(), "no package started");
    // The chain and the future settled at 15 minutes and left its universe;
    // no package it still holds has a dated leg.
    assert_eq!(rel.universe(), [InstrumentId(0), InstrumentId(1)]);
    assert!(
        rel.positions()
            .iter()
            .flat_map(|(_, legs)| legs)
            .all(|(id, n)| id.get() <= 1 || *n == 0),
        "{:?}",
        rel.positions()
    );
    let executed: u64 = rel.executed_by_relation().values().sum();
    assert!(executed > 0, "no package executed: {:?}", rel.records());
    // The gate report counts the same executions.
    let report = live.relations.as_ref().expect("relation report");
    assert_eq!(report.executed(), executed);
    assert_eq!(
        report.relations.values().map(|c| c.started).sum::<u64>(),
        rel.records().len() as u64
    );
    assert!(
        live.tape
            .outputs
            .iter()
            .any(|l| l.contains("Agent(AgentId(4))")),
        "no order of the relation arbitrageur on the tape"
    );
    // Replaying the input tape on a fresh venue, with no agent, gives the
    // recorded outputs.
    let replayed = replay(&cfg, &live.tape.recorded).expect("replay");
    assert_eq!(replayed.len(), live.tape.outputs.len());
    assert_eq!(hash(&replayed), hash(&live.tape.outputs));
    // And a second live run is the same run.
    let again = run(&cfg);
    assert_eq!(hash(&again.tape.inputs), hash(&live.tape.inputs));
    assert_eq!(hash(&again.tape.outputs), hash(&live.tape.outputs));
    assert_eq!(
        again.relation_arb.as_ref().map(|a| a.records().to_vec()),
        Some(rel.records().to_vec())
    );
    written(&cfg, &live);
}

/// Config schema 6 (XM3-20a) records the agent: `write_run` writes the
/// run, the manifest decodes to the same configuration, and the directory
/// replays to its stored output hash.
fn written(cfg: &Rm2Config, live: &xynthex_scenarios::rm2::Rm2Run) {
    let dir = support::RunDir::new("relation-arb-written");
    let manifest = write_run(&dir, cfg, live, fingerprint_input()).expect("written");
    assert_eq!(manifest.agents.version, 7);
    assert_eq!(config_of(&manifest).unwrap(), *cfg);
    let replayed = replay_run_dir(&dir, &fingerprint_input()).expect("replays");
    assert_eq!(replayed.config, *cfg);
    assert_eq!(hash(&replayed.outputs), hash(&live.tape.outputs));
}
