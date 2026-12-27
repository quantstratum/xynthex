//! The R-M2 lockstep variant (XM5-14; `docs/design/lockstep.md` 8, 10 test 3
//! and 11).

#[path = "support/mod.rs"]
mod support;

use std::num::NonZeroU64;
use std::path::PathBuf;
use xynthex_driver::lockstep::Step;
use xynthex_scenarios::lockstep::{LockstepRm2, LockstepRm2Run};
use xynthex_scenarios::rm2::{self, ControlledConfig, Rm2Config};
use xynthex_scenarios::run_files::{
    CONFIG_SCHEMA_LOCKSTEP, RunFileError, config_of, fingerprint_input, manifest, replay_run_dir,
    write_lockstep_run, write_lockstep_run_refused, write_run,
};
use xynthex_tape::manifest::{EvalRole, Lockstep, LockstepEnd};
use xynthex_types::xenc::SortedVec;
use xynthex_types::{AgentId, SimDuration, SimTime};

const SEC: u64 = 1_000_000_000;

fn base(step_s: u64) -> Rm2Config {
    let mut cfg = Rm2Config::short(17);
    cfg.arbitrageur = false;
    cfg.controlled = Some(ControlledConfig {
        kind: "test-controller".to_owned(),
        crate_name: "xynthex-scenarios".to_owned(),
        version: "0.1.0".to_owned(),
        think: SimDuration(0),
        step: SimDuration(step_s * SEC),
        second: false,
        rate_limit: None,
    });
    cfg
}

fn scenario(step_s: u64) -> LockstepRm2 {
    LockstepRm2 {
        base: base(step_s),
        max_commands: NonZeroU64::new(3).expect("3"),
    }
}

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("lockstep-rm2")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.parent().expect("parent")).expect("dir");
    d
}

fn group() -> Lockstep {
    Lockstep {
        max_commands: 3,
        role: EvalRole::Training,
        training_ref: None,
        agents: SortedVec::new(vec![(2, [1; 32])]).expect("sorted"),
    }
}

#[test]
fn the_manifest_records_the_controlled_agent_and_its_step() {
    let mut m = manifest(&base(1), fingerprint_input()).expect("manifest");
    assert_eq!(m.agents.version, CONFIG_SCHEMA_LOCKSTEP);
    m.lockstep = Some(group());
    let back = config_of(&m).expect("reads back");
    assert_eq!(back, base(1), "the controlled record round trips");
    // The step enters the scenario hash and the RunId.
    let two = manifest(&base(2), fingerprint_input()).expect("manifest");
    assert_ne!(m.run.run_id, two.run.run_id);
    // A run without the controlled agent keeps its schema.
    let mut plain = base(1);
    plain.controlled = None;
    let p = manifest(&plain, fingerprint_input()).expect("manifest");
    assert_ne!(p.agents.version, CONFIG_SCHEMA_LOCKSTEP);
}

#[test]
fn the_arbitrageur_and_a_controlled_agent_are_refused_together() {
    let mut cfg = base(1);
    cfg.arbitrageur = true;
    assert_eq!(cfg.validate(), Err("arbitrageur"));
    let mut cfg = base(1);
    cfg.controlled.as_mut().expect("some").step = SimDuration(0);
    assert_eq!(cfg.validate(), Err("controlled.step"));
    // Step and think are on the 1 ms grid of every R-M2 duration.
    let mut cfg = base(1);
    cfg.controlled.as_mut().expect("some").step = SimDuration(1_500_000_000 + 1);
    assert_eq!(cfg.validate(), Err("controlled.step"));
    let mut cfg = base(1);
    cfg.controlled.as_mut().expect("some").think = SimDuration(500_000);
    assert_eq!(cfg.validate(), Err("controlled.think"));
}

#[test]
#[should_panic(expected = "a controlled agent runs only in lockstep")]
fn an_afap_run_refuses_a_controlled_agent() {
    let _ = rm2::run(&base(1));
}

#[test]
fn schema_9_and_the_lockstep_group_go_together() {
    // config_of (and so replay) refuses schema 9 without the group, and a
    // group without schema 9.
    let m = manifest(&base(1), fingerprint_input()).expect("manifest");
    assert!(m.lockstep.is_none());
    assert_eq!(
        config_of(&m),
        Err(RunFileError::InvalidConfig { field: "lockstep" })
    );
    let mut plain = base(1);
    plain.controlled = None;
    let mut m = manifest(&plain, fingerprint_input()).expect("manifest");
    m.lockstep = Some(group());
    assert_eq!(
        config_of(&m),
        Err(RunFileError::InvalidConfig { field: "lockstep" })
    );
}

#[test]
fn the_writers_refuse_a_mismatched_controlled_agent() {
    let lockstep = scenario(1);
    let mut run = LockstepRm2Run::start(&lockstep, 29).expect("start");
    let results = run.end(LockstepEnd::Abandoned).expect("end");
    let core = run.sealed_core().expect("sealed");
    let journal = core.venue.exchange().ledger().journal();
    let write = |cfg: &Rm2Config, group: Lockstep, name: &str| {
        write_lockstep_run(
            &dir(name),
            cfg,
            &run.tape().tape,
            journal,
            group,
            results.lockstep.clone(),
            results.run.end,
            fingerprint_input(),
        )
        .err()
    };
    let mut plain = lockstep.config(29);
    plain.controlled = None;
    assert_eq!(
        write(&plain, group(), "no-controlled"),
        Some(RunFileError::InvalidConfig {
            field: "controlled"
        })
    );
    let mut other = group();
    other.agents = SortedVec::new(vec![(3, [1; 32])]).expect("sorted");
    assert_eq!(
        write(&lockstep.config(29), other, "other-ids"),
        Some(RunFileError::InvalidConfig { field: "lockstep" })
    );
    // write_run refuses a configuration with a controlled agent.
    let mut afap_cfg = lockstep.config(29);
    afap_cfg.controlled = None;
    let afap = rm2::run(&afap_cfg);
    assert_eq!(
        write_run(
            &dir("afap-controlled"),
            &lockstep.config(29),
            &afap,
            fingerprint_input()
        )
        .err(),
        Some(RunFileError::InvalidConfig {
            field: "controlled"
        })
    );
}

/// lockstep.md 10 test 3: a controlled agent that never submits gives the
/// tape of R-M2 without the arbitrageur, run under AFAP.
#[test]
fn a_silent_controlled_agent_leaves_the_afap_tape() {
    let lockstep = scenario(1);
    let mut run = LockstepRm2Run::start(&lockstep, 17).expect("start");
    let mut decisions = 0_u64;
    let results = loop {
        match run.run_until_decision().expect("runs") {
            Step::Decision(d) => {
                decisions += 1;
                let actions = d
                    .agents
                    .iter()
                    .map(|(a, deliveries)| (*a, vec![(deliveries.len() - 1, Vec::new())]))
                    .collect();
                run.submit(&actions).expect("submit");
            }
            Step::Ended(results) => break results,
        }
    };
    assert_eq!(results.lockstep.end, None, "the scenario stop ended it");
    assert!(decisions > 0);
    let mut plain = base(1);
    plain.controlled = None;
    let afap = rm2::run(&plain);
    let key = |r: &rm2::Recorded| (r.seq, r.key.t, r.key.class, r.key.sub, r.input.clone());
    let lock: Vec<_> = run.tape().tape.recorded.iter().map(key).collect();
    let reference: Vec<_> = afap.tape.recorded.iter().map(key).collect();
    assert_eq!(lock, reference, "the same inputs");
    assert_eq!(
        run.tape().tape.encoded,
        afap.tape.encoded,
        "the same outputs"
    );
}

#[test]
fn an_ended_episode_writes_a_run_that_replays() {
    let lockstep = scenario(1);
    let mut run = LockstepRm2Run::start(&lockstep, 23).expect("start");
    assert!(run.sealed_core().is_none(), "no core while Running");
    for _ in 0..3 {
        match run.run_until_decision().expect("runs") {
            Step::Decision(d) => {
                let actions = d
                    .agents
                    .iter()
                    .map(|(a, deliveries)| (*a, vec![(deliveries.len() - 1, Vec::new())]))
                    .collect();
                assert!(run.sealed_core().is_none(), "no core while Pending");
                run.submit(&actions).expect("submit");
            }
            Step::Ended(_) => panic!("ended early"),
        }
    }
    let results = run.end(LockstepEnd::Truncated).expect("end");
    let d = dir("ended");
    let m = write_lockstep_run(
        &d,
        &lockstep.config(23),
        &run.tape().tape,
        run.sealed_core()
            .expect("sealed")
            .venue
            .exchange()
            .ledger()
            .journal(),
        group(),
        results.lockstep.clone(),
        results.run.end,
        fingerprint_input(),
    )
    .expect("written");
    assert!(m.lockstep.is_some());
    let replayed = replay_run_dir(&d, &fingerprint_input()).expect("replays");
    assert_eq!(replayed.output_hash, m.results.expect("sealed").output_hash);
    assert_eq!(replayed.config, lockstep.config(23));
    assert!(replayed.refusals.is_empty());

    // ADR 0016 section 15: a refusal is taped only at a decision instant
    // `b_j`, and the replay gives it back.
    let step = lockstep.step().expect("step").0;
    let agent = AgentId(group().controlled().next().expect("controlled"));
    let write = |path: &std::path::Path, t: u64| {
        write_lockstep_run_refused(
            path,
            &lockstep.config(23),
            &run.tape().tape,
            run.sealed_core()
                .expect("sealed")
                .venue
                .exchange()
                .ledger()
                .journal(),
            group(),
            results.lockstep.clone(),
            &[(agent, SimTime(t))],
            results.run.end,
            fingerprint_input(),
        )
    };
    for t in [0, step + 1] {
        assert!(
            write(&dir("refused-bad"), t).is_err(),
            "not a decision instant: {t}"
        );
    }
    let path = dir("refused");
    write(&path, 2 * step).expect("written");
    let replayed = replay_run_dir(&path, &fingerprint_input()).expect("replays");
    assert_eq!(replayed.refusals, vec![(agent, SimTime(2 * step))]);
}

/// A lockstep run with neither a second agent nor a rate limit writes
/// config schema 9 byte for byte as before XM5-14b: the hashes of its three
/// blocks were computed on `main` at f25e4b02, at crate version 0.1.0.
/// The agents block records the market maker's and the noise trader's
/// crate version in their descriptors (CORE 10.2), so it is hashed with
/// that version written as 0.1.0: a release moves the recorded version,
/// never this layout (v1.0.0 to 1.0.16 failed here on the version alone).
#[test]
fn schema_9_blocks_are_unchanged() {
    let m = manifest(&base(1), fingerprint_input()).expect("manifest");
    let hex = |b: &[u8]| blake3::hash(b).to_hex().to_string();
    let (agents, rewritten) = support::at_pinned_version(&m.agents.bytes);
    assert_eq!(rewritten, 2, "the market maker's and the noise trader's");
    assert_eq!(support::at_pinned_version(&m.initial_config.bytes).1, 0);
    assert_eq!(support::at_pinned_version(&m.fundamental.bytes).1, 0);
    assert_eq!(
        (
            m.initial_config.version,
            m.agents.version,
            m.fundamental.version
        ),
        (9, 9, 9)
    );
    assert_eq!(
        hex(&m.initial_config.bytes),
        "149b71b78a1547ef6f3c24b479c364539aeadc7bc662edc120fbc8a22e01c9da"
    );
    assert_eq!(
        hex(&agents),
        "e2b5894a952c395db7dc81563c274412ff8c7f6ca8e2b29d341d242768ee8dc8"
    );
    assert_eq!(
        hex(&m.fundamental.bytes),
        "9ea4de1194939f43fe3654508aa062c7a5883f7e94fb2f54b5dcba17404eb9d3"
    );
}

/// The funding flow of a controlled account is delivered at the marks
/// latency after the input that booked it, to its own agent; a flow of
/// another account is not delivered (ADR 0016 sections 4 and 13).
#[test]
fn a_funding_flow_is_delivered_at_the_marks_latency() {
    use xynthex_core::funding::FundingRecord;
    use xynthex_core::ledger::{Cause, CcpFlow, LedgerInput, Refs};
    use xynthex_core::venue::VenueOutput;
    use xynthex_scenarios::lockstep::funding_deliveries;
    use xynthex_scenarios::rm2::{Delivery, Out};
    use xynthex_types::{AgentId, Seq, SimTime, wide::Exact};
    let t = SimTime(600 * SEC);
    let flow = |account| CcpFlow {
        account,
        instrument: Some(rm2::PERP_ID),
        amount: Exact::ZERO,
        long: None,
    };
    let record = FundingRecord {
        instrument: rm2::PERP_ID,
        t,
        premium: rust_decimal::Decimal::ZERO,
        valid_samples: 0,
        interest: rust_decimal::Decimal::ZERO,
        rate: rust_decimal::Decimal::ZERO,
        mark: rust_decimal::Decimal::ONE,
        input: LedgerInput::CcpFlows {
            seq: Seq(1),
            t,
            cause: Cause::Funding,
            refs: Refs::FundingInstant(t),
            flows: vec![flow(rm2::MM), flow(rm2::ARB), flow(rm2::NOISE)],
        },
    };
    let latency = rm2::constants().marks_latency;
    assert!(latency.0 > 0);
    let accounts = [(AgentId(2), rm2::ARB), (AgentId(3), rm2::NOISE)];
    let got = funding_deliveries(&accounts, latency, t, &[Out(VenueOutput::Funding(record))])
        .expect("deliveries");
    let at = t.checked_add(latency).expect("t");
    assert_eq!(
        got,
        vec![
            (at, Delivery::AccountFunding(AgentId(2), flow(rm2::ARB), t)),
            (
                at,
                Delivery::AccountFunding(AgentId(3), flow(rm2::NOISE), t)
            ),
        ]
    );
}

/// XM6-23: the R-M2 lockstep host with linear-impact feedback. The
/// fundamental block carries version 12 over the lockstep base and reads
/// back; `feedback_of` reads the mode from the manifest; the scenario hash
/// covers the record; an episode writes and replays; an exogenous run keeps
/// its blocks; a record whose base is not the other blocks' is refused.
#[test]
fn a_feedback_lockstep_run_records_its_term_and_replays() {
    use xynthex_driver::fundamental::{Feedback, FeedbackKinds, LinearImpactParams};
    use xynthex_scenarios::run_files::{CONFIG_SCHEMA_RM2_FEEDBACK, feedback_of};
    use xynthex_tape::identity::scenario_hash;
    let feedback = Feedback::LinearImpact(LinearImpactParams {
        lambda: xynthex_types::Decimal::new(1, 5),
        instruments: FeedbackKinds::DEFAULT,
        cap: xynthex_types::Decimal::new(1, 2),
    });
    let mut cfg = base(1);
    cfg.feedback = feedback;
    let mut m = manifest(&cfg, fingerprint_input()).expect("manifest");
    m.lockstep = Some(group());
    assert_eq!(m.fundamental.version, CONFIG_SCHEMA_RM2_FEEDBACK);
    assert_eq!(m.agents.version, CONFIG_SCHEMA_LOCKSTEP);
    assert_eq!(config_of(&m).expect("reads back"), cfg);
    assert_eq!(feedback_of(&m).expect("mode"), feedback);
    let mut plain = manifest(&base(1), fingerprint_input()).expect("manifest");
    plain.lockstep = Some(group());
    assert_eq!(plain.fundamental.version, CONFIG_SCHEMA_LOCKSTEP);
    assert_eq!(feedback_of(&plain).expect("mode"), Feedback::Exogenous);
    assert_ne!(
        scenario_hash(&m).expect("hash"),
        scenario_hash(&plain).expect("hash"),
        "the scenario hash covers the feedback record"
    );
    // The refusals of a feedback block (a base that is not the other
    // blocks', a mode that is not linear-impact, invalid kinds, every block
    // at the feedback version) are unit tests of `run_files`.

    // An episode with feedback writes and replays to its output hash.
    let lockstep = LockstepRm2 {
        base: cfg.clone(),
        max_commands: NonZeroU64::new(3).expect("3"),
    };
    let mut run = LockstepRm2Run::start(&lockstep, 23).expect("start");
    for _ in 0..3 {
        let Step::Decision(d) = run.run_until_decision().expect("runs") else {
            panic!("ended early");
        };
        let actions = d
            .agents
            .iter()
            .map(|(a, ds)| {
                let buy = xynthex_driver::agent::AgentCommand::New {
                    instrument: rm2::PERP_ID,
                    side: xynthex_core::orders::Side::Buy,
                    qty: xynthex_types::Lots(1),
                    kind: xynthex_core::orders::OrderKind::Market,
                    cl_ord_id: None,
                };
                (*a, vec![(ds.len() - 1, vec![buy])])
            })
            .collect();
        run.submit(&actions).expect("submit");
    }
    let results = run.end(LockstepEnd::Truncated).expect("end");
    let d = dir("feedback");
    let written = write_lockstep_run(
        &d,
        &lockstep.config(23),
        &run.tape().tape,
        run.sealed_core()
            .expect("sealed")
            .venue
            .exchange()
            .ledger()
            .journal(),
        group(),
        results.lockstep.clone(),
        results.run.end,
        fingerprint_input(),
    )
    .expect("written");
    assert_eq!(written.fundamental.version, CONFIG_SCHEMA_RM2_FEEDBACK);
    let replayed = replay_run_dir(&d, &fingerprint_input()).expect("replays");
    assert_eq!(
        replayed.output_hash,
        written.results.expect("sealed").output_hash
    );
    assert_eq!(replayed.config, lockstep.config(23));
}

/// The R-M2 term counts the declared instruments, so
/// the same seed and actions give another fundamental path with feedback
/// than without.
#[test]
fn feedback_changes_the_r_m2_fundamental_path() {
    use xynthex_core::venue::VenueInput;
    use xynthex_driver::fundamental::{Feedback, FeedbackKinds, LinearImpactParams};
    let path = |feedback: Feedback| {
        let mut cfg = base(1);
        cfg.feedback = feedback;
        let lockstep = LockstepRm2 {
            base: cfg,
            max_commands: NonZeroU64::new(3).expect("3"),
        };
        let mut run = LockstepRm2Run::start(&lockstep, 23).expect("start");
        for _ in 0..5 {
            let Step::Decision(d) = run.run_until_decision().expect("runs") else {
                panic!("ended early");
            };
            let actions = d
                .agents
                .iter()
                .map(|(a, ds)| {
                    let buy = xynthex_driver::agent::AgentCommand::New {
                        instrument: rm2::PERP_ID,
                        side: xynthex_core::orders::Side::Buy,
                        qty: xynthex_types::Lots(5),
                        kind: xynthex_core::orders::OrderKind::Market,
                        cl_ord_id: None,
                    };
                    (*a, vec![(ds.len() - 1, vec![buy])])
                })
                .collect();
            run.submit(&actions).expect("submit");
        }
        run.end(LockstepEnd::Truncated).expect("end");
        run.tape()
            .tape
            .recorded
            .iter()
            .filter_map(|r| match r.input {
                VenueInput::Fundamental(v) => Some(v),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let exogenous = path(Feedback::Exogenous);
    let linear = path(Feedback::LinearImpact(LinearImpactParams {
        lambda: xynthex_types::Decimal::new(1, 2),
        instruments: FeedbackKinds::DEFAULT,
        cap: xynthex_types::Decimal::new(1, 1),
    }));
    assert_eq!(exogenous.len(), linear.len());
    assert_ne!(exogenous, linear, "the term moves the fundamental");
}
