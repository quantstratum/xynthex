//! The lockstep host over R-FULL and the library scenarios (X-M6 slice
//! XM6-22): controlled agents on their own accounts, the listings
//! delivered to them, the lockstep scenario hash and the run files, and a
//! scripted controller episode on each library scenario and R-M3 variant
//! that replays to its output hash.

use std::num::NonZeroU64;
use std::path::PathBuf;
use xynthex_core::orders::{OrderKind, Side, Tif};
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::lockstep::{LockstepResults, Step};
use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::lockstep_rfull::{Lifecycle, LockstepRFull, LockstepRFullRun, Report};
use xynthex_scenarios::rfull::{self, CONTROLLED_FIRST, PERP, RFullConfig, RFullControlled};
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_LOCKSTEP, RunFileError, controlled_accounts, fingerprint_input,
    lockstep_rfull_scenario_hash, replay_rfull_dir, rfull_config_of, rfull_manifest,
    write_rfull_lockstep_run, write_rfull_run,
};
use xynthex_tape::manifest::{ClockMode, EvalRole, Lockstep, LockstepEnd, Tier};
use xynthex_types::xenc::SortedVec;
use xynthex_types::{AccountId, AgentId, Lots, SimDuration, SimTime};

const SEC: u64 = 1_000_000_000;
/// DES-MARL 5: `max_steps` on the library scenarios.
const MAX_STEPS: u64 = 16;

fn controlled(count: u32) -> RFullControlled {
    RFullControlled {
        count,
        kind: "scripted-controller".to_owned(),
        crate_name: "xynthex-scenarios".to_owned(),
        version: "0.1.0".to_owned(),
        think: SimDuration(0),
        step: SimDuration(SEC),
        decision_offset: xynthex_scenarios::rfull::LIBRARY_DECISION_OFFSET,
    }
}

fn lockstep(mut base: RFullConfig, count: u32) -> LockstepRFull {
    base.controlled = Some(controlled(count));
    LockstepRFull {
        base,
        max_commands: NonZeroU64::new(4).expect("4"),
    }
}

fn group(count: u32) -> Lockstep {
    Lockstep {
        max_commands: 4,
        role: EvalRole::Trained,
        training_ref: None,
        agents: SortedVec::new(
            (0..count)
                .map(|k| (CONTROLLED_FIRST + k, [7; 32]))
                .collect(),
        )
        .expect("sorted"),
    }
}

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("lockstep-rfull")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.parent().expect("parent")).expect("dir");
    d
}

/// What a scripted episode saw.
#[derive(Default, Debug)]
struct Seen {
    decisions: u64,
    listed: u64,
    marks: u64,
    orders: u64,
    /// Funding flows of the agent's account delivered.
    funding: u64,
    /// Settlements (delistings) delivered.
    expired: u64,
    /// Listings delivered after the first decision: the roll's.
    late_listed: u64,
    /// Settlement or exercise rows of the agent's account delivered.
    settled: u64,
    /// Late listed series whose book the replica showed at a later
    /// decision, and delisted series checked bookless (XM6-17b0).
    late_books: u64,
    bookless_delisted: u64,
    /// Per agent, each delivered public trade with the decision instant it
    /// came with, in delivery order.
    delivered: std::collections::BTreeMap<
        AgentId,
        Vec<(SimTime, xynthex_scenarios::lockstep_rfull::PublicTrade)>,
    >,
}

/// The scripted controller: at each decision delivery an agent rests one
/// lot on the perpetual one tick inside its touch (agents alternate the
/// side), and every fourth decision it also takes one lot at market.
/// Silent runs submit nothing. Ends by the scenario stop or by truncation
/// at [`MAX_STEPS`].
///
/// It also checks the delivery timing of ADR 0016 sections 4 and 12 and
/// DES-MARL 4.1: a funding flow of the agent's account at `t` and the
/// settlement of a series expiring at `E` reach the agent at the first
/// decision at or after `t + L` (`E + L`), `L` the marks latency, as do
/// the marks published at `t`; a
/// listing after `t_0` (the roll at `E`) reaches it at the decision of
/// that settlement.
fn episode(run: &mut LockstepRFullRun, silent: bool) -> (LockstepResults, Seen) {
    episode_of(run, silent, MAX_STEPS, false)
}

/// [`episode`] over `steps` decisions.
/// With `buy_late`, each agent also buys one lot at market of the first
/// series listed after `t_0`, at the decision its listing arrives with.
fn episode_of(
    run: &mut LockstepRFullRun,
    silent: bool,
    steps: u64,
    buy_late: bool,
) -> (LockstepResults, Seen) {
    let mut seen = Seen::default();
    let latency = xynthex_scenarios::rm2::constants().marks_latency;
    let mut expiry: std::collections::BTreeMap<xynthex_types::InstrumentId, SimTime> =
        std::collections::BTreeMap::new();
    let mut previous: Option<SimTime> = None;
    // Series listed after t_0 and not yet delisted, and delisted series.
    let mut late_ids: std::collections::BTreeSet<xynthex_types::InstrumentId> =
        std::collections::BTreeSet::new();
    let mut delisted: std::collections::BTreeSet<xynthex_types::InstrumentId> =
        std::collections::BTreeSet::new();
    let due = |at: SimTime, previous: Option<SimTime>, b: SimTime| {
        let at = SimTime(at.0 + latency.0);
        assert!(at <= b, "delivered at {b:?} before it was due at {at:?}");
        assert!(
            previous.is_none_or(|p| at > p),
            "due at {at:?} but held past the decision at {previous:?}"
        );
    };
    loop {
        if seen.decisions == steps {
            let results = run.end(LockstepEnd::Truncated).expect("end");
            return (results, seen);
        }
        match run.run_until_decision().expect("runs") {
            Step::Decision(d) => {
                seen.decisions += 1;
                let mut actions = Vec::new();
                for (agent, deliveries) in &d.agents {
                    let mut settled = false;
                    let mut listed_late = false;
                    let mut late_series: Option<xynthex_types::InstrumentId> = None;
                    for delivery in deliveries {
                        for r in &delivery.reports {
                            match r {
                                Report::Listed(specs) => {
                                    seen.listed += 1;
                                    for spec in specs {
                                        if let Some(dated) = spec.spec().dated {
                                            expiry.insert(spec.spec().id, dated.expiry);
                                        }
                                    }
                                    if previous.is_some() {
                                        seen.late_listed += 1;
                                        listed_late = true;
                                        late_series = late_series
                                            .or_else(|| specs.first().map(|s| s.spec().id));
                                        late_ids.extend(specs.iter().map(|s| s.spec().id));
                                    }
                                }
                                Report::Marks(marks, _) => {
                                    seen.marks += 1;
                                    for mark in marks {
                                        due(mark.t, previous, d.t);
                                    }
                                }
                                Report::Order(_) => seen.orders += 1,
                                Report::Funding { t, .. } => {
                                    seen.funding += 1;
                                    due(*t, previous, d.t);
                                }
                                Report::Trades(trades) => {
                                    for tr in trades {
                                        assert!(tr.qty.0 > 0);
                                    }
                                    seen.delivered
                                        .entry(*agent)
                                        .or_default()
                                        .extend(trades.iter().map(|tr| (d.t, *tr)));
                                }
                                Report::Lifecycle(Lifecycle::Settlement { t, expiry, .. }) => {
                                    seen.settled += 1;
                                    // A settlement is booked at its expiry.
                                    assert_eq!(t, expiry, "settled at its expiry");
                                    due(*t, previous, d.t);
                                }
                                Report::Lifecycle(
                                    Lifecycle::Liquidation { t, .. } | Lifecycle::Adl { t, .. },
                                ) => due(*t, previous, d.t),
                                Report::Expired(ids) => {
                                    seen.expired += 1;
                                    delisted.extend(ids.iter().copied());
                                    late_ids.retain(|i| !ids.contains(i));
                                    settled = true;
                                    for id in ids {
                                        let e = expiry.get(id).copied().expect("listed before");
                                        due(e, previous, d.t);
                                    }
                                }
                            }
                        }
                    }
                    assert!(
                        !listed_late || settled,
                        "a listing after t_0 comes with its settlement"
                    );
                    let last = deliveries.len() - 1;
                    if buy_late {
                        let feed = &deliveries[last].feed;
                        for id in &late_ids {
                            let top = feed.top(*id);
                            if top.bid.is_some() || top.ask.is_some() {
                                seen.late_books += 1;
                            }
                        }
                        for id in &delisted {
                            let top = feed.top(*id);
                            assert!(
                                top.bid.is_none() && top.ask.is_none(),
                                "the delisted {id:?} still shows a book"
                            );
                            seen.bookless_delisted += 1;
                        }
                    }
                    let mut commands = Vec::new();
                    if !silent {
                        let top = deliveries[last].feed.top(PERP);
                        let buy = agent.0 % 2 == 1;
                        let touch = if buy { top.bid } else { top.ask };
                        if let Some((price, _)) = touch {
                            let price = if buy {
                                xynthex_types::Ticks(price.0 + 1)
                            } else {
                                xynthex_types::Ticks(price.0.saturating_sub(1).max(1))
                            };
                            commands.push(AgentCommand::New {
                                instrument: PERP,
                                side: if buy { Side::Buy } else { Side::Sell },
                                qty: Lots(1),
                                kind: OrderKind::Limit {
                                    price,
                                    tif: Tif::Gtc,
                                },
                                cl_ord_id: None,
                            });
                        }
                        // XM6-23: at the first decision, one lot of the
                        // nearest dated instrument, so a settlement inside
                        // the episode reaches the account.
                        if seen.decisions == 1
                            && let Some((id, _)) = expiry
                                .iter()
                                .filter(|(_, e)| **e > d.t)
                                .min_by_key(|(id, e)| (**e, **id))
                        {
                            commands.push(AgentCommand::New {
                                instrument: *id,
                                side: if buy { Side::Buy } else { Side::Sell },
                                qty: Lots(1),
                                kind: OrderKind::Market,
                                cl_ord_id: None,
                            });
                        }
                        if buy_late && let Some(id) = late_series {
                            commands.push(AgentCommand::New {
                                instrument: id,
                                side: Side::Buy,
                                qty: Lots(1),
                                kind: OrderKind::Market,
                                cl_ord_id: None,
                            });
                        }
                        if seen.decisions % 4 == 0 {
                            commands.push(AgentCommand::New {
                                instrument: PERP,
                                side: if buy { Side::Sell } else { Side::Buy },
                                qty: Lots(1),
                                kind: OrderKind::Market,
                                cl_ord_id: None,
                            });
                        }
                    }
                    actions.push((*agent, vec![(last, commands)]));
                }
                run.submit(&actions).expect("submit");
                previous = Some(d.t);
            }
            Step::Ended(results) => return (results, seen),
        }
    }
}

/// Runs a scripted episode of `base` with two controlled agents, writes
/// it, replays it to its output hash and checks the run files.
fn scripted(name: &str, base: RFullConfig, seed: u64) -> (Seen, xynthex_tape::manifest::Manifest) {
    let ls = lockstep(base, 2);
    let cfg = ls.config(seed);
    let mut run = LockstepRFullRun::start(&ls, seed).expect("start");
    let (results, seen) = episode(&mut run, false);
    assert!(seen.decisions > 0, "{name}");
    let d = dir(name);
    let m = write_rfull_lockstep_run(
        &d,
        &cfg,
        run.tape(),
        group(2),
        results.lockstep.clone(),
        &[],
        results.run.end,
        fingerprint_input(),
    )
    .expect("written");
    assert_eq!(
        m.initial_config.version, RFULL_CONFIG_SCHEMA_LOCKSTEP,
        "{name}"
    );
    assert_eq!(m.run.tier, Tier::External, "{name}");
    assert_eq!(m.run.clock_mode, ClockMode::Lockstep, "{name}");
    assert_eq!(m.library.is_some(), cfg.library.is_some(), "{name}");
    assert_eq!(rfull_config_of(&m).expect("reads"), cfg, "{name}");
    assert_eq!(
        controlled_accounts(&m),
        Some(vec![
            (CONTROLLED_FIRST, AccountId(CONTROLLED_FIRST)),
            (CONTROLLED_FIRST + 1, AccountId(CONTROLLED_FIRST + 1)),
        ]),
        "{name}: one account per controlled agent"
    );
    let hash = m.results.as_ref().expect("sealed").output_hash;
    assert_eq!(
        Some(hash),
        run.tape().summary.as_ref().map(|s| s.output_hash),
        "{name}"
    );
    let replayed = replay_rfull_dir(&d, &fingerprint_input()).expect("replays");
    assert_eq!(
        replayed.output_hash, hash,
        "{name}: replays to its output hash"
    );
    assert_eq!(replayed.config, cfg, "{name}");
    // The lockstep scenario hash does not depend on the seed.
    let a = lockstep_rfull_scenario_hash(&cfg, fingerprint_input()).expect("hash");
    let b = lockstep_rfull_scenario_hash(&ls.config(seed + 1), fingerprint_input()).expect("hash");
    assert_eq!(a, b, "{name}");
    assert_eq!(
        a,
        xynthex_tape::identity::scenario_hash(&m).expect("hash"),
        "{name}: the run's scenario hash is the declared one"
    );
    println!("{name}: {seen:?}, output {hash:02x?}");
    (seen, m)
}

/// The `make ci` episode: a short R-FULL run (B4 for 6 s), two agents.
#[test]
fn a_short_scripted_episode_replays() {
    let (seen, _) = scripted("short", RFullConfig::seconds(7, 6), 7);
    assert!(seen.listed >= 2, "{seen:?}");
    assert!(seen.marks > 0, "{seen:?}");
}

/// A lockstep training run with linear-impact feedback (DES-BENCH 2, gate
/// item 1): the v7 feedback fundamental block composes with the v8
/// controlled record; the manifest reads back, and the episode replays to
/// its output hash.
#[test]
fn a_lockstep_run_with_feedback_composes_and_replays() {
    use xynthex_driver::fundamental::{Feedback, FeedbackKinds, LinearImpactParams};
    use xynthex_scenarios::run_files::RFULL_CONFIG_SCHEMA_FEEDBACK;
    let base = RFullConfig {
        feedback: Feedback::LinearImpact(LinearImpactParams {
            lambda: xynthex_types::Decimal::new(1, 5),
            instruments: FeedbackKinds::DEFAULT,
            cap: xynthex_types::Decimal::new(1, 2),
        }),
        ..RFullConfig::seconds(7, 6)
    };
    let (seen, m) = scripted("feedback", base, 7);
    assert!(seen.decisions > 0, "{seen:?}");
    assert_eq!(m.initial_config.version, RFULL_CONFIG_SCHEMA_LOCKSTEP);
    assert_eq!(m.agents.version, RFULL_CONFIG_SCHEMA_LOCKSTEP);
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_FEEDBACK);
}

/// Release gate (`make gate`): 6 to 10 min in debug.
#[test]
#[ignore = "release gate: make gate"]
fn a_scripted_episode_on_each_library_scenario_replays() {
    for (name, base, seed) in [
        ("jump-crash", RFullConfig::jump_crash(51), 51),
        ("vol-spike", RFullConfig::vol_spike(52), 52),
        ("funding-squeeze", RFullConfig::funding_squeeze(53), 53),
        ("expiry-pinning", RFullConfig::expiry_pinning(54), 54),
        (
            "liquidity-withdrawal",
            RFullConfig::liquidity_withdrawal(55),
            55,
        ),
    ] {
        let (seen, _) = scripted(name, base, seed);
        assert_eq!(seen.decisions, MAX_STEPS, "{name}: truncated at max_steps");
        // DES-MARL 4.1: the listing at t_0 reaches both agents.
        assert!(seen.listed >= 2, "{name}: {seen:?}");
        assert!(seen.marks > 0, "{name}: {seen:?}");
        assert!(seen.orders > 0, "{name}: {seen:?}");
        for agent in [AgentId(CONTROLLED_FIRST), AgentId(CONTROLLED_FIRST + 1)] {
            assert!(
                seen.delivered.get(&agent).is_some_and(|v| !v.is_empty()),
                "{name}: public trades for {agent:?}"
            );
        }
        // ADR 0016 sections 4 and 12, DES-MARL 4.1, timed in `episode`.
        if name == "funding-squeeze" {
            assert!(seen.funding > 0, "{name}: a funding flow: {seen:?}");
        }
        if name == "expiry-pinning" {
            assert!(seen.expired > 0, "{name}: a settlement: {seen:?}");
            assert!(seen.late_listed > 0, "{name}: the roll's listing: {seen:?}");
            // XM6-23: the settlement of the agents' dated lot reaches them.
            assert!(seen.settled > 0, "{name}: a settlement row: {seen:?}");
        }
    }
}

/// Release gate (`make gate`): over 25 min in debug.
#[test]
#[ignore = "release gate: make gate"]
fn a_scripted_episode_on_the_rm3_variants_replays() {
    for (name, base) in [
        ("rm3-two-days", RFullConfig::rm3_days(3, 2)),
        ("rm3-liquidation", RFullConfig::rm3_liquidation(3, false)),
        ("rm3-liquidation-pm", RFullConfig::rm3_liquidation_pm(3)),
        ("rm3-relations", RFullConfig::rm3_relations(3)),
    ] {
        let (seen, _) = scripted(name, base, 3);
        assert!(seen.listed >= 2, "{name}: {seen:?}");
    }
}

/// lockstep.md 10 test 3 on R-FULL: a controller that never submits gives
/// the tape of the AFAP host, whose controlled agents are silent.
#[test]
fn a_silent_controller_leaves_the_afap_tape() {
    let ls = lockstep(RFullConfig::seconds(7, 6), 1);
    let mut run = LockstepRFullRun::start(&ls, 7).expect("start");
    // Run to the scenario stop.
    let mut decisions = 0;
    let results = loop {
        match run.run_until_decision().expect("runs") {
            Step::Decision(d) => {
                decisions += 1;
                let actions = d
                    .agents
                    .iter()
                    .map(|(a, ds)| (*a, vec![(ds.len() - 1, Vec::new())]))
                    .collect();
                run.submit(&actions).expect("submit");
            }
            Step::Ended(results) => break results,
        }
    };
    assert_eq!(results.lockstep.end, None, "the scenario stop ended it");
    assert!(decisions > 0);
    let afap = rfull::run_with_mode(&ls.config(7), &mut Afap, true);
    // The queue's insertion counter is not on the tape (the decision
    // timers take some): the tape header is the seq, the instant, the
    // class and the sub.
    let key = |(seq, k, input): &(u64, xynthex_driver::scheduler::OrderKey, _)| {
        (*seq, k.t, k.class, k.sub, Clone::clone(input))
    };
    let lock: Vec<_> = run.tape().recorded().iter().map(key).collect();
    let reference: Vec<_> = afap
        .recorded
        .as_deref()
        .expect("recorded")
        .iter()
        .map(key)
        .collect();
    assert!(lock == reference, "the same inputs");
    assert_eq!(
        run.tape().summary.as_ref().map(|s| s.output_hash),
        Some(afap.tape.output_hash),
        "the same outputs"
    );
    // The AFAP host does not write a run with controlled agents.
    let d = dir("afap-refused");
    assert!(matches!(
        write_rfull_run(&d, &ls.config(7), &afap, fingerprint_input()),
        Err(RunFileError::InvalidConfig {
            field: "controlled"
        })
    ));
}

#[test]
fn the_writer_refuses_a_mismatched_group_or_refusal() {
    let ls = lockstep(RFullConfig::seconds(7, 6), 1);
    let cfg = ls.config(7);
    let mut run = LockstepRFullRun::start(&ls, 7).expect("start");
    let mut seen = 0;
    while seen < 2 {
        let Step::Decision(d) = run.run_until_decision().expect("runs") else {
            panic!("ended early");
        };
        seen += 1;
        let actions = d
            .agents
            .iter()
            .map(|(a, ds)| (*a, vec![(ds.len() - 1, Vec::new())]))
            .collect();
        run.submit(&actions).expect("submit");
    }
    let results = run.end(LockstepEnd::Truncated).expect("end");
    let write = |name: &str, g: Lockstep, refusals: &[(AgentId, SimTime)]| {
        write_rfull_lockstep_run(
            &dir(name),
            &cfg,
            run.tape(),
            g,
            results.lockstep.clone(),
            refusals,
            results.run.end,
            fingerprint_input(),
        )
    };
    assert!(matches!(
        write("two", group(2), &[]),
        Err(RunFileError::InvalidConfig { field: "lockstep" })
    ));
    let agent = AgentId(CONTROLLED_FIRST);
    let b1 = SimTime(cfg.start.0 + SEC + rfull::LIBRARY_DECISION_OFFSET.0);
    assert!(matches!(
        write("off", group(1), &[(agent, SimTime(b1.0 + 1))]),
        Err(RunFileError::InvalidConfig { field: "refusals" })
    ));
    let m = write("refused", group(1), &[(agent, b1)]).expect("a refusal at b_1");
    assert!(m.results.is_some());
    assert_eq!(
        m.refusals.as_ref().map(|r| r.as_slice().to_vec()),
        Some(vec![(agent.0, b1)])
    );
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("lockstep-rfull")
        .join("refused");
    let replayed =
        replay_rfull_dir(&path, &fingerprint_input()).expect("a run with a refusal replays");
    assert_eq!(
        replayed.refusals,
        vec![(agent, b1)],
        "the replay gives it back"
    );
}

#[test]
fn every_other_rfull_manifest_is_unchanged() {
    // A configuration without controlled agents keeps its version and
    // blocks: the controlled field is absent from them.
    for cfg in [RFullConfig::jump_crash(51), RFullConfig::rm3(3)] {
        let m = rfull_manifest(&cfg, fingerprint_input()).expect("manifest");
        assert!(m.initial_config.version < RFULL_CONFIG_SCHEMA_LOCKSTEP);
        let mut with = cfg.clone();
        with.controlled = Some(controlled(1));
        let w = rfull_manifest(&with, fingerprint_input()).expect("manifest");
        assert_eq!(w.initial_config.version, RFULL_CONFIG_SCHEMA_LOCKSTEP);
        assert_ne!(m.agents, w.agents);
        assert_eq!(m.fundamental.bytes, w.fundamental.bytes);
        assert_eq!(m.initial_config.bytes, w.initial_config.bytes);
        assert_eq!(m.library, w.library);
    }
}

#[test]
fn the_controlled_profile_is_validated() {
    let mut cfg = RFullConfig::jump_crash(51);
    for (c, field) in [
        (
            RFullControlled {
                count: 0,
                ..controlled(1)
            },
            "controlled.count",
        ),
        (
            RFullControlled {
                step: SimDuration(SEC + 1),
                decision_offset: xynthex_scenarios::rfull::LIBRARY_DECISION_OFFSET,
                ..controlled(1)
            },
            "controlled.step",
        ),
        (
            RFullControlled {
                step: SimDuration(SEC / 2),
                decision_offset: xynthex_scenarios::rfull::LIBRARY_DECISION_OFFSET,
                ..controlled(1)
            },
            "controlled.step",
        ),
        (
            RFullControlled {
                step: SimDuration(3600 * SEC),
                decision_offset: xynthex_scenarios::rfull::LIBRARY_DECISION_OFFSET,
                ..controlled(1)
            },
            "controlled.step",
        ),
        (
            // think + L_max = step, L_max the 1 ms inbound latency.
            RFullControlled {
                think: SimDuration(SEC - 1_000_000),
                ..controlled(1)
            },
            "controlled.think",
        ),
        (
            RFullControlled {
                think: SimDuration(1),
                ..controlled(1)
            },
            "controlled.think",
        ),
    ] {
        cfg.controlled = Some(c);
        assert_eq!(cfg.validate(), Err(field));
    }
    cfg.controlled = Some(RFullControlled {
        think: SimDuration(SEC - 2_000_000),
        ..controlled(1)
    });
    assert_eq!(cfg.validate(), Ok(()));
}

/// XM6-23: the lifecycle events of a controlled
/// account, at the marks latency, cut to what it may see (ADR 0016 section
/// 4): its own settlement rows; a `Due` list cut to it; its side of an
/// ADL (as a counterparty its own lines only, as the bankrupt side its
/// lots per instrument with no counterparty); two controlled accounts
/// named by one record each get their own part.
#[test]
fn lifecycle_events_reach_only_the_named_account() {
    use xynthex_core::ledger::{SettlementRecord, SettlementRow};
    use xynthex_core::lifecycle::ExpiryRecord;
    use xynthex_core::liquidation::{AdlRecord, AdlRecordLine, LiquidationRecord};
    use xynthex_core::venue::VenueOutput;
    use xynthex_scenarios::lockstep_rfull::{AdlFigures, AdlSide, lifecycle_events};
    use xynthex_scenarios::rm2::Out;
    use xynthex_types::{Decimal, ExecId, InstrumentId, Seq};
    let a = AccountId(CONTROLLED_FIRST);
    let b = AccountId(CONTROLLED_FIRST + 1);
    let other = AccountId(11);
    let third = AccountId(12);
    let (agent_a, agent_b) = (AgentId(CONTROLLED_FIRST), AgentId(CONTROLLED_FIRST + 1));
    let row = |account| SettlementRow {
        account,
        q: 2,
        basis: 100,
        transfer: 7,
        realised: 3,
    };
    let line = |instrument: u32, counterparty, rank, lots, index| AdlRecordLine {
        instrument: InstrumentId(instrument),
        counterparty,
        rank,
        lots: Lots(lots),
        at_mark: false,
        exec_bankrupt: ExecId { seq: Seq(9), index },
        exec_counterparty: ExecId {
            seq: Seq(9),
            index: index + 1,
        },
    };
    let adl = |account, lines| {
        Out(VenueOutput::Liquidation(LiquidationRecord::Adl(
            AdlRecord {
                account,
                y: 5,
                y_prime: 4,
                n: 3,
                n_all: 2,
                lines,
            },
        )))
    };
    let figures = AdlFigures {
        y: 5,
        y_prime: 4,
        n: 3,
        n_all: 2,
    };
    let t = SimTime(5 * SEC);
    let outputs = vec![
        Out(VenueOutput::Expiry(ExpiryRecord {
            expiry: t,
            price: Decimal::ONE_THOUSAND,
            samples: 1,
            fixings: Vec::new(),
            carried: None,
            stale_count: 0,
            legs: Vec::new(),
            settlements: vec![SettlementRecord {
                seq: Seq(9),
                t,
                instrument: InstrumentId(3),
                expiry: t,
                price: Decimal::ONE_THOUSAND,
                rows: vec![row(other), row(a)],
            }],
        })),
        // A mixed due list naming both controlled accounts and another.
        Out(VenueOutput::Liquidation(LiquidationRecord::Due(vec![
            other, a, b,
        ]))),
        // Another account's pass: nothing reaches the agents.
        Out(VenueOutput::Liquidation(LiquidationRecord::Ended {
            account: other,
            outcome: xynthex_core::liquidation::Outcome::Recovered,
        })),
        // An ADL of `other` against `a` (twice), `third` and `b`.
        adl(
            other,
            vec![
                line(6, a, 0, 2, 0),
                line(6, third, 1, 5, 2),
                line(1, a, 0, 1, 4),
                line(1, b, 1, 3, 6),
            ],
        ),
        // An ADL of `a` itself against `other` and `third`.
        adl(
            a,
            vec![
                line(6, other, 0, 2, 8),
                line(6, third, 1, 3, 10),
                line(1, other, 0, 1, 12),
            ],
        ),
    ];
    let latency = xynthex_scenarios::rm2::constants().marks_latency;
    let at = SimTime(t.0 + latency.0);
    let got =
        lifecycle_events(&[(agent_a, a), (agent_b, b)], latency, t, &outputs).expect("events");
    assert!(got.iter().all(|(when, _, _)| *when == at));
    let of = |agent| -> Vec<Lifecycle> {
        got.iter()
            .filter(|(_, g, _)| *g == agent)
            .map(|(_, _, e)| e.clone())
            .collect()
    };
    let due = |account| Lifecycle::Liquidation {
        t,
        record: LiquidationRecord::Due(vec![account]),
    };
    let ea = of(agent_a);
    assert_eq!(ea.len(), 4, "{ea:?}");
    assert!(matches!(
        &ea[0],
        Lifecycle::Settlement { row, instrument: InstrumentId(3), .. } if row.account == a
    ));
    assert_eq!(ea[1], due(a), "the due list cut to the account");
    assert_eq!(
        ea[2],
        Lifecycle::Adl {
            t,
            figures,
            side: AdlSide::Counterparty {
                lines: vec![line(6, a, 0, 2, 0), line(1, a, 0, 1, 4)],
            },
        },
        "its own lines only"
    );
    assert_eq!(
        ea[3],
        Lifecycle::Adl {
            t,
            figures,
            side: AdlSide::Bankrupt {
                closes: vec![(InstrumentId(1), Lots(1)), (InstrumentId(6), Lots(5))],
            },
        },
        "lots per instrument, no counterparty"
    );
    let eb = of(agent_b);
    assert_eq!(
        eb,
        vec![
            due(b),
            Lifecycle::Adl {
                t,
                figures,
                side: AdlSide::Counterparty {
                    lines: vec![line(1, b, 1, 3, 6)],
                },
            },
        ]
    );
    assert!(
        lifecycle_events(&[(agent_a, AccountId(99))], latency, t, &outputs)
            .expect("events")
            .is_empty()
    );
}

/// `feedback_of` reads an R-FULL feedback manifest
/// and an R-M2 one, and refuses a manifest of a schema it does not read.
#[test]
fn feedback_of_reads_both_families_and_refuses_an_unknown_schema() {
    use xynthex_driver::fundamental::{Feedback, FeedbackKinds, LinearImpactParams};
    use xynthex_scenarios::run_files::{feedback_of, manifest};
    let p = LinearImpactParams {
        lambda: xynthex_types::Decimal::new(1, 5),
        instruments: FeedbackKinds::DEFAULT,
        cap: xynthex_types::Decimal::new(1, 2),
    };
    let cfg = RFullConfig {
        feedback: Feedback::LinearImpact(p),
        ..RFullConfig::seconds(7, 6)
    };
    let m = rfull_manifest(&cfg, fingerprint_input()).expect("manifest");
    assert_eq!(feedback_of(&m).expect("reads"), Feedback::LinearImpact(p));
    let m = rfull_manifest(&RFullConfig::seconds(7, 6), fingerprint_input()).expect("manifest");
    assert_eq!(feedback_of(&m).expect("reads"), Feedback::Exogenous);
    let rm2 = manifest(
        &xynthex_scenarios::rm2::Rm2Config::short(3),
        fingerprint_input(),
    )
    .expect("manifest");
    assert_eq!(feedback_of(&rm2).expect("reads"), Feedback::Exogenous);
    let mut unknown = rm2.clone();
    unknown.initial_config.version = 999;
    unknown.agents.version = 999;
    unknown.fundamental.version = 999;
    assert!(feedback_of(&unknown).is_err(), "never exogenous by default");

    // R-M2 lockstep manifests: version 9 with one
    // controlled agent, 10 with a second, and the feedback block 11 over
    // the lockstep base.
    use xynthex_scenarios::rm2::{ControlledConfig, Rm2Config};
    use xynthex_scenarios::run_files::{
        CONFIG_SCHEMA_LOCKSTEP, CONFIG_SCHEMA_LOCKSTEP_EXT, CONFIG_SCHEMA_RM2_FEEDBACK,
    };
    let lockstep = |second: bool| {
        let mut cfg = Rm2Config::short(17);
        cfg.arbitrageur = false;
        if second {
            cfg.noise_every = 0;
        }
        cfg.controlled = Some(ControlledConfig {
            kind: "test-controller".to_owned(),
            crate_name: "xynthex-scenarios".to_owned(),
            version: "0.1.0".to_owned(),
            think: SimDuration(0),
            step: SimDuration(SEC),
            second,
            rate_limit: None,
        });
        cfg
    };
    let group = |ids: &[u32]| Lockstep {
        max_commands: 3,
        role: EvalRole::Training,
        training_ref: None,
        agents: SortedVec::new(ids.iter().map(|a| (*a, [1; 32])).collect()).expect("sorted"),
    };
    for (cfg, ids, version) in [
        (lockstep(false), vec![2], CONFIG_SCHEMA_LOCKSTEP),
        (lockstep(true), vec![2, 3], CONFIG_SCHEMA_LOCKSTEP_EXT),
    ] {
        let mut m = manifest(&cfg, fingerprint_input()).expect("manifest");
        m.lockstep = Some(group(&ids));
        assert_eq!(m.fundamental.version, version);
        assert_eq!(feedback_of(&m).expect("reads"), Feedback::Exogenous);
        let mut with = cfg.clone();
        with.feedback = Feedback::LinearImpact(p);
        let mut m = manifest(&with, fingerprint_input()).expect("manifest");
        m.lockstep = Some(group(&ids));
        assert_eq!(m.agents.version, version);
        assert_eq!(m.fundamental.version, CONFIG_SCHEMA_RM2_FEEDBACK);
        assert_eq!(feedback_of(&m).expect("reads"), Feedback::LinearImpact(p));
    }
}

/// An own pass record reaches its account whole,
/// and only it.
#[test]
fn an_own_pass_record_reaches_its_account() {
    use xynthex_core::liquidation::{LiquidationRecord, Outcome};
    use xynthex_core::venue::VenueOutput;
    use xynthex_scenarios::lockstep_rfull::lifecycle_events;
    use xynthex_scenarios::rm2::Out;
    let a = AccountId(CONTROLLED_FIRST);
    let b = AccountId(CONTROLLED_FIRST + 1);
    let (agent_a, agent_b) = (AgentId(CONTROLLED_FIRST), AgentId(CONTROLLED_FIRST + 1));
    let t = SimTime(5 * SEC);
    let ended = LiquidationRecord::Ended {
        account: a,
        outcome: Outcome::Recovered,
    };
    let earmark = LiquidationRecord::Earmark {
        account: a,
        amount: 7,
        set: true,
    };
    let outputs = vec![
        Out(VenueOutput::Liquidation(earmark.clone())),
        Out(VenueOutput::Liquidation(ended.clone())),
    ];
    let latency = xynthex_scenarios::rm2::constants().marks_latency;
    let got =
        lifecycle_events(&[(agent_a, a), (agent_b, b)], latency, t, &outputs).expect("events");
    let at = SimTime(t.0 + latency.0);
    assert_eq!(
        got,
        vec![
            (at, agent_a, Lifecycle::Liquidation { t, record: earmark }),
            (at, agent_a, Lifecycle::Liquidation { t, record: ended }),
        ]
    );
}

/// The fills of a `ReduceOnly` pass's liquidation
/// orders reach the controlled account they close, at the marks latency,
/// and only it; an agent's own fills are left to its report router.
#[test]
fn liquidation_order_fills_reach_their_account() {
    use std::collections::BTreeSet;
    use xynthex_core::orders::{Owner, Side};
    use xynthex_core::outputs::{CoreOutput, Fill, Liquidity, Terminal};
    use xynthex_core::venue::VenueOutput;
    use xynthex_scenarios::lockstep_rfull::liquidation_reports;
    use xynthex_scenarios::rm2::Out;
    use xynthex_types::{ClOrdId, ExecId, InstrumentId, OrderId, Seq, Ticks, TradeId};
    let a = AccountId(CONTROLLED_FIRST);
    let b = AccountId(CONTROLLED_FIRST + 1);
    let (agent_a, agent_b) = (AgentId(CONTROLLED_FIRST), AgentId(CONTROLLED_FIRST + 1));
    let t = SimTime(5 * SEC);
    let fill = |order: u64, account, index| {
        CoreOutput::Fill(Fill {
            exec: ExecId { seq: Seq(3), index },
            trade: TradeId(u64::from(index)),
            order: OrderId(order),
            account,
            instrument: InstrumentId(1),
            side: Side::Sell,
            liquidity: Liquidity::Taker,
            price: Ticks(100),
            qty: Lots(4),
            leaves: Lots(0),
            fee: 0,
            leg: None,
        })
    };
    let accepted = |order: u64, owner| CoreOutput::Accepted {
        order: OrderId(order),
        owner,
        cl_ord_id: ClOrdId(1),
        instrument: InstrumentId(1),
        limit: Ticks(90),
        side: xynthex_core::orders::Side::Buy,
        qty: xynthex_types::Lots(1),
        display: None,
    };
    let liq = fill(20, a, 1);
    let outputs = vec![
        Out(VenueOutput::Core(accepted(10, Owner::Agent(agent_b)))),
        Out(VenueOutput::Core(fill(10, b, 0))),
        Out(VenueOutput::Core(accepted(20, Owner::Liquidation))),
        Out(VenueOutput::Core(liq.clone())),
        Out(VenueOutput::Core(fill(20, AccountId(11), 2))),
        Out(VenueOutput::Core(CoreOutput::Done {
            order: OrderId(20),
            terminal: Terminal::Filled,
        })),
    ];
    let latency = xynthex_scenarios::rm2::constants().marks_latency;
    let mut open = BTreeSet::new();
    let got = liquidation_reports(
        &[(agent_a, a), (agent_b, b)],
        latency,
        t,
        &outputs,
        &mut open,
    )
    .expect("reports");
    assert_eq!(got, vec![(SimTime(t.0 + latency.0), agent_a, liq)]);
    assert!(open.is_empty(), "a done order is forgotten");
}

/// `liquidation_reports` over the real outputs
/// of the R-M3 liquidation variants, the levered account taken as the
/// controlled one. Every fill of the account is its own order's or a
/// liquidation order's, which the function returns; with the ADL closes
/// and the settlements they rebuild the ledger's positions.
#[test]
#[ignore = "release gate: make gate"]
fn liquidation_reports_cover_a_liquidated_account() {
    use std::collections::{BTreeMap, BTreeSet};
    use xynthex_core::orders::Owner;
    use xynthex_core::outputs::CoreOutput;
    use xynthex_core::venue::VenueOutput;
    use xynthex_scenarios::lockstep_rfull::liquidation_reports;
    use xynthex_scenarios::rfull::LEVERED;
    use xynthex_scenarios::rm2::Out;
    use xynthex_types::{InstrumentId, OrderId};
    for (name, cfg, covered) in [
        ("covered", RFullConfig::rm3_liquidation(6, true), true),
        ("adl", RFullConfig::rm3_liquidation(6, false), false),
    ] {
        let run = rfull::run_with_mode(&cfg, &mut Afap, true);
        let recorded = run.recorded.as_deref().expect("recorded");
        let (per_input, venue) = rfull::replay_outputs(&cfg, recorded).expect("replay");
        let account = AccountId(LEVERED);
        let agent = AgentId(LEVERED);
        let latency = xynthex_scenarios::rm2::constants().marks_latency;
        let mut open = BTreeSet::new();
        let mut own: BTreeSet<OrderId> = BTreeSet::new();
        let mut lots: BTreeMap<InstrumentId, i128> = BTreeMap::new();
        let (mut n_own, mut n_liq, mut n_adl) = (0_u64, 0_u64, 0_u64);
        for ((_, key, _), outs) in recorded.iter().zip(per_input) {
            let wrapped: Vec<Out> = outs.iter().cloned().map(Out).collect();
            let reports =
                liquidation_reports(&[(agent, account)], latency, key.t, &wrapped, &mut open)
                    .expect("reports");
            assert!(open.is_empty(), "{name}: an IOC order is done in its input");
            let reported: Vec<CoreOutput> = reports.into_iter().map(|(_, _, r)| r).collect();
            for o in &outs {
                match o {
                    VenueOutput::Core(CoreOutput::Accepted { order, owner, .. })
                        if *owner == Owner::Agent(agent) =>
                    {
                        own.insert(*order);
                    }
                    VenueOutput::Core(c @ CoreOutput::Fill(f)) if f.account == account => {
                        let signed = if f.side == Side::Buy {
                            i128::from(f.qty.0)
                        } else {
                            -i128::from(f.qty.0)
                        };
                        if own.contains(&f.order) {
                            n_own += 1;
                            assert!(!reported.contains(c), "{name}: an own fill reported twice");
                        } else {
                            assert!(reported.contains(c), "{name}: a fill not routed: {f:?}");
                            n_liq += 1;
                        }
                        *lots.entry(f.instrument).or_insert(0) += signed;
                    }
                    VenueOutput::Core(CoreOutput::AdlClose(a)) if a.account == account => {
                        n_adl += 1;
                        lots.insert(a.instrument, i128::from(a.position));
                    }
                    VenueOutput::Expiry(e) => {
                        for s in &e.settlements {
                            if s.rows.iter().any(|r| r.account == account) {
                                lots.insert(s.instrument, 0);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        println!("{name}: {n_own} own fills, {n_liq} liquidation fills, {n_adl} ADL closes");
        assert!(n_own > 0, "{name}: the levered account trades");
        if covered {
            assert!(n_liq > 0, "{name}: a pass closes with liquidation orders");
        } else {
            assert!(n_adl > 0, "{name}: the ADL closes the account");
        }
        let ledger = venue.exchange().ledger();
        for (instrument, n) in &lots {
            assert_eq!(
                i128::from(ledger.position(account, *instrument).q),
                *n,
                "{name}: {instrument:?} rebuilt from the delivered reports"
            );
        }
    }
}

/// Each controlled agent's delivered public trades are
/// exactly those of the recorded tape, rebuilt by replay: every trade of
/// every listed instrument (a series listed after `t_0` included), in tape
/// order, each with the first decision at or after `t + LAT_MD`, none held
/// past it, none twice, none missing up to the last decision.
#[test]
fn delivered_trades_are_the_tape_trades() {
    use xynthex_core::outputs::CoreOutput;
    use xynthex_core::venue::VenueOutput;
    use xynthex_driver::feed::LatencyModel;
    // Four 9 s days, so series listed at the rolls trade inside the run.
    const STEPS: u64 = 34;
    let mut base = RFullConfig::expiry_pinning(54);
    base.measured = SimDuration(4 * rfull::RM3_DAY.0);
    let ls = lockstep(base, 2);
    let cfg = ls.config(54);
    let mut run = LockstepRFullRun::start(&ls, 54).expect("start");
    let (results, seen) = episode_of(&mut run, false, STEPS, true);
    let d = dir("trades");
    write_rfull_lockstep_run(
        &d,
        &cfg,
        run.tape(),
        group(2),
        results.lockstep.clone(),
        &[],
        results.run.end,
        fingerprint_input(),
    )
    .expect("written");
    let recorded = xynthex_scenarios::run_files::read_unverified_inputs(&d).expect("inputs");
    let (per_input, _) = rfull::replay_outputs(&cfg, &recorded).expect("replay");
    let LatencyModel::Fixed(lat) = xynthex_scenarios::rm2::constants().feed_latency else {
        panic!("a fixed market data latency");
    };
    // The decision instants: every second from t_0 + 1 s, offset by
    // the library decision offset (XM6-27).
    let decisions: Vec<SimTime> = (1..=STEPS)
        .map(|j| SimTime(cfg.start.0 + j * SEC + rfull::LIBRARY_DECISION_OFFSET.0))
        .collect();
    let last = *decisions.last().expect("decisions");
    let initial: std::collections::BTreeSet<_> = rfull::initial_listing(&cfg)
        .into_iter()
        .map(|(s, _)| s.spec().id)
        .collect();
    let mut expected = Vec::new();
    for ((_, key, _), outs) in recorded.iter().zip(&per_input) {
        for o in outs {
            if let VenueOutput::Core(CoreOutput::Trade(tr)) = o {
                let due = SimTime(key.t.0 + lat.0);
                if due > last {
                    continue;
                }
                let at = *decisions.iter().find(|b| **b >= due).expect("a decision");
                expected.push((
                    at,
                    xynthex_scenarios::lockstep_rfull::PublicTrade {
                        t: key.t,
                        instrument: tr.instrument,
                        price: tr.price,
                        qty: tr.qty,
                        taker_side: tr.taker_side,
                    },
                ));
            }
        }
    }
    let late = expected
        .iter()
        .filter(|(_, tr)| !initial.contains(&tr.instrument))
        .count();
    println!(
        "trades: {} expected, {late} on series listed after t_0; per agent {:?}",
        expected.len(),
        seen.delivered
            .iter()
            .map(|(a, v)| (a.0, v.len()))
            .collect::<Vec<_>>()
    );
    assert!(!expected.is_empty(), "the run trades");
    assert!(late > 0, "a series listed after t_0 trades");
    assert!(
        seen.late_books > 0,
        "a late series shows a book in the replica"
    );
    assert!(
        seen.bookless_delisted > 0,
        "a delisted series was checked bookless"
    );
    for agent in [AgentId(CONTROLLED_FIRST), AgentId(CONTROLLED_FIRST + 1)] {
        let got = seen.delivered.get(&agent).cloned().unwrap_or_default();
        assert_eq!(
            got, expected,
            "agent {agent:?}: the tape's trades, each at its decision"
        );
    }
}

/// An episode of the hosted market whose two accounts send what `script`
/// gives at each decision, 300 ms after the marks, from the best prices of
/// the perpetual: its outputs.
fn hosted(
    by_makers: bool,
    script: impl Fn(u64, Option<(xynthex_types::Ticks, xynthex_types::Ticks)>) -> [Vec<AgentCommand>; 2],
) -> Vec<(u64, xynthex_core::venue::VenueOutput)> {
    use xynthex_driver::fundamental::{Feedback, FeedbackKinds};
    let mut base = RFullConfig::hosted_market(7, 26);
    let Feedback::LinearImpact(p) = &mut base.feedback else {
        panic!("the hosted market has an impact");
    };
    assert!(p.instruments.by_makers());
    if !by_makers {
        p.instruments = FeedbackKinds::DEFAULT.with(FeedbackKinds::FUTURE);
    }
    let mut ls = lockstep(base, 2);
    if let Some(c) = &mut ls.base.controlled {
        c.decision_offset = SimDuration(3 * SEC / 10);
    }
    let start = ls.base.start.0;
    let mut run = LockstepRFullRun::start(&ls, 7).expect("starts");
    while let Step::Decision(d) = run.run_until_decision().expect("runs") {
        let top = d.agents.iter().find_map(|(_, x)| x.last()).and_then(|x| {
            let top = x.feed.top(PERP);
            Some((top.bid?.0, top.ask?.0))
        });
        let mut sent = script((d.t.0 - start) / SEC, top);
        let actions: Vec<_> = d
            .agents
            .iter()
            .filter(|(_, x)| !x.is_empty())
            .map(|(a, x)| {
                let k = usize::from(a.0 != CONTROLLED_FIRST);
                (*a, vec![(x.len() - 1, std::mem::take(&mut sent[k]))])
            })
            .collect();
        run.submit(&actions).expect("submits");
    }
    let tape = run.tape();
    tape.outputs
        .iter()
        .map(|(_, t, o)| (t.0 - start, o.clone()))
        .collect()
}

fn limit(side: Side, qty: u64, price: xynthex_types::Ticks, tif: Tif) -> Vec<AgentCommand> {
    vec![AgentCommand::New {
        instrument: PERP,
        side,
        qty: Lots(qty),
        kind: OrderKind::Limit { price, tif },
        cl_ord_id: None,
    }]
}

/// What `account` traded in the perpetual by `until`, in lots.
fn traded(out: &[(u64, xynthex_core::venue::VenueOutput)], account: u32, until: u64) -> u64 {
    use xynthex_core::outputs::CoreOutput;
    use xynthex_core::venue::VenueOutput;
    out.iter()
        .filter_map(|(t, o)| match o {
            VenueOutput::Core(CoreOutput::Fill(f))
                if f.account == AccountId(account) && f.instrument == PERP && *t < until =>
            {
                Some(f.qty.0)
            }
            _ => None,
        })
        .sum()
}

/// The makers quote around where an order takes the marks before the next
/// ones come (ADR 0017 section 2.2, QA P75): within the second, their bids
/// reach an offer that rests 8 bp over the market the order was sent at.
/// Without it they wait for the marks.
#[test]
fn the_makers_quote_ahead_of_the_marks() {
    let taken = |by_makers: bool| {
        let out = hosted(by_makers, |k, top| match (k, top) {
            (20, Some((_, ask))) => {
                let over = |parts: u128| xynthex_types::Ticks(ask.0 + ask.0 * parts / 10_000);
                [
                    limit(Side::Buy, 2_000, over(100), Tif::Ioc),
                    limit(Side::Sell, 1, over(8), Tif::Gtc),
                ]
            }
            _ => [Vec::new(), Vec::new()],
        });
        assert!(traded(&out, CONTROLLED_FIRST, 21 * SEC) > 1_500);
        traded(&out, CONTROLLED_FIRST + 1, 21 * SEC)
    };
    assert_eq!((taken(true), taken(false)), (1, 0));
}

/// What two accounts that are not makers trade with each other does not move
/// the index: 3,000 XYZ that would take it 30 bp (ADR 0017 section 2.2).
#[test]
fn a_trade_without_a_maker_does_not_move_the_index() {
    use xynthex_core::venue::VenueOutput;
    use xynthex_types::{InstrumentId, Ticks};
    let end = |by_makers: bool, trades: bool| {
        let rested = std::cell::Cell::new(None);
        let out = hosted(by_makers, |k, top| match (k, top) {
            (20, Some((_, ask))) if trades => {
                let price = Ticks(ask.0 - 1);
                rested.set(Some(price));
                [Vec::new(), limit(Side::Sell, 3_000, price, Tif::Gtc)]
            }
            (21, _) => match rested.get() {
                Some(price) => [limit(Side::Buy, 3_000, price, Tif::Ioc), Vec::new()],
                None => [Vec::new(), Vec::new()],
            },
            _ => [Vec::new(), Vec::new()],
        });
        let crossed = traded(&out, CONTROLLED_FIRST, 26 * SEC);
        assert_eq!(crossed > 2_000, trades, "{crossed}");
        let mark = out.iter().rev().find_map(|(t, o)| match o {
            VenueOutput::Mark(m) if m.instrument == InstrumentId(0) && *t <= 22 * SEC => {
                Some(m.value)
            }
            _ => None,
        });
        mark.expect("a mark")
    };
    let bp = |by_makers: bool| {
        let (with, without) = (end(by_makers, true), end(by_makers, false));
        (with / without - xynthex_types::Decimal::ONE) * xynthex_types::Decimal::from(10_000)
    };
    let (counted, plain) = (bp(true), bp(false));
    assert!(counted.abs() < xynthex_types::Decimal::from(3), "{counted}");
    assert!(plain > xynthex_types::Decimal::from(20), "{plain}");
}
