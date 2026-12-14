//! ADR 0016 section 9 tests 2, 3, 4 and 6 over the R-M2 lockstep variant.

use rust_decimal::Decimal;
use std::path::PathBuf;
use tessera_rl_core::EpisodeEnd;
use xynthex_core::orders::Owner;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_rl::replay::{recompute, replay};
use xynthex_rl::{Action, Env, EnvConfig, EnvError, Profile, episode_seed, gate_profile};
use xynthex_scenarios::rm2::{self, Rm2Config};
use xynthex_tape::manifest::{EvalRole, LockstepEnd};
use xynthex_types::{AgentId, SimTime};

const MAX_STEPS: u64 = 20;
const AGENT: AgentId = AgentId(2);

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("xynthex-rl")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("test dir");
    d
}

fn config(run_dir: Option<PathBuf>) -> EnvConfig {
    let mut base = Rm2Config::short(0);
    base.arbitrageur = false;
    EnvConfig {
        scenario: xynthex_rl::host::Scenario::Rm2(base),
        profile: gate_profile(MAX_STEPS).expect("gate profile"),
        run_dir,
        role: EvalRole::Training,
        training_ref: None,
        policy_hash: [7; 32],
        second_agent: false,
        rate_limit: None,
        direct_view: false,
    }
}

/// A random policy: a uniform row among those the space decodes, from a
/// CORE 6 stream (the instrument, then an offered kind, then each head
/// inside that instrument's grid).
fn random_heads(env: &Env, rng: &mut Stream) -> Vec<usize> {
    let spec = env.profile().spec();
    let mut pick = |n: usize| -> usize {
        let n = u64::try_from(n.max(1)).expect("u64");
        usize::try_from(rng.next_u64() % n).expect("usize")
    };
    let instruments = env.profile().instruments();
    let i = pick(instruments.len());
    let kinds: Vec<usize> = spec
        .offered_kinds(i)
        .expect("kinds")
        .iter()
        .enumerate()
        .filter(|(_, on)| **on)
        .map(|(k, _)| k)
        .collect();
    let kind = kinds[pick(kinds.len())];
    let space = &instruments[i];
    let heads = vec![
        kind,
        i,
        pick(space.bid_offsets_ticks.len()),
        pick(space.ask_offsets_ticks.len()),
        pick(space.sizes_lots.len()),
        pick(space.sizes_lots.len()),
        0,
    ];
    spec.decode_action(&heads).expect("a row inside the space");
    heads
}

/// Runs one episode of `policy`; returns the actions taken.
fn episode(
    env: &mut Env,
    seed: u64,
    mut policy: impl FnMut(&Env, u64) -> Vec<usize>,
) -> Vec<Vec<usize>> {
    let reset = env.reset(seed).expect("reset");
    assert_eq!(reset.end, None);
    assert_eq!(reset.t, SimTime(1_000_000_000), "b_0 = t_0 + step_ns");
    assert_eq!(reset.agents.len(), 1);
    assert_eq!(reset.agents[0].values.len(), 22);
    let mut taken = Vec::new();
    let mut j = 0;
    loop {
        let heads = policy(env, j);
        taken.push(heads.clone());
        let out = env
            .step(&[Action {
                agent: AGENT,
                heads,
            }])
            .expect("step");
        j += 1;
        let a = &out.agents[0];
        assert!(
            a.observation
                .values
                .iter()
                .all(|v| (-1.0..=1.0).contains(v))
        );
        assert!(a.info.commands.len() <= 3, "max_commands");
        assert_eq!(
            a.info.dropped, 0,
            "the drop rule never fires in the gate profile"
        );
        if out.end.is_some() {
            assert_eq!(out.end, Some(EpisodeEnd::Truncated));
            break;
        }
    }
    assert_eq!(j, MAX_STEPS, "max_steps actions");
    taken
}

#[test]
fn a_random_policy_episode_replays_and_its_rewards_recompute() {
    let mut env = Env::new(config(Some(dir("random")))).expect("env");
    let mut rng = Stream::new(42, StreamKey::new(Domain::AGENT, 2, 0));
    episode(&mut env, episode_seed(42, 0), |env, _| {
        random_heads(env, &mut rng)
    });
    assert!(env.is_finished());
    assert!(matches!(env.step(&[]), Err(EnvError::Finished)));
    let ep = env.last_episode().expect("an episode");
    let (path, manifest) = ep.written.clone().expect("written");
    let results = manifest.results.clone().expect("sealed");
    let outcome = results.lockstep.clone().expect("lockstep outcome");
    assert_eq!(outcome.end, Some(LockstepEnd::Truncated));
    assert_eq!(
        outcome.decisions.as_slice(),
        &[(AGENT.0, MAX_STEPS + 1)],
        "max_steps + 1 decisions"
    );
    assert!(manifest.lockstep.is_some());
    // Test 2: the tape replays to its output hash.
    let (replayed, outputs) = replay(&path).expect("replays");
    assert_eq!(replayed.output_hash, results.output_hash);
    // Test 3: each reward and flag given equals the one recomputed from the
    // replayed outputs, in Decimal.
    assert_eq!(ep.given.len(), usize::try_from(MAX_STEPS).expect("usize"));
    let mut total = Decimal::ZERO;
    for g in &ep.given {
        let penalty = env.profile().penalty();
        let (reward, default) =
            recompute(&outputs, g.agent, g.from, g.to, penalty, &replayed.refusals)
                .expect("recompute");
        assert_eq!(reward, g.reward, "step to {:?}", g.to);
        assert_eq!(default, g.end == Some(EpisodeEnd::Terminated));
        total += reward.reward;
    }
    let first = ep.given.first().expect("a step").reward.before;
    let last = ep.given.last().expect("a step").reward.after;
    assert_eq!(
        total,
        last - first,
        "with no penalty the sum is the equity change"
    );
    assert!(
        ep.given.iter().any(|g| g.reward.reward != Decimal::ZERO),
        "the episode trades: some reward is not zero"
    );
}

#[test]
fn a_scripted_policy_twice_gives_equal_hashes() {
    let script = |_: &Env, j: u64| -> Vec<usize> {
        match j % 4 {
            0 => vec![1, 0, 1, 1, 0, 0, 0],
            1 => vec![4, 1, 0, 0, 1, 0, 0],
            2 => vec![6, 0, 0, 0, 0, 0, 0],
            _ => vec![2, 0, 0, 0, 1, 0, 0],
        }
    };
    let mut hashes = Vec::new();
    for n in 0..2 {
        let mut env = Env::new(config(Some(dir(&format!("scripted-{n}"))))).expect("env");
        episode(&mut env, episode_seed(5, 1), script);
        let (_, m) = env
            .last_episode()
            .expect("ep")
            .written
            .clone()
            .expect("written");
        let r = m.results.expect("sealed");
        hashes.push((m.run.run_id, r.input_hash, r.output_hash));
    }
    assert_eq!(hashes[0], hashes[1]);
}

#[test]
fn an_action_outside_the_space_changes_nothing() {
    let script = |_: &Env, _: u64| vec![1, 0, 1, 1, 0, 0, 0];
    // Reference: no refused call.
    let mut a = Env::new(config(Some(dir("refused-ref")))).expect("env");
    episode(&mut a, 9, script);
    // The same, with every class of action outside the `MultiDiscrete`
    // space refused at the first decision. A combination inside the space
    // that the spec refuses is a refused action instead (tests/refused.rs).
    let mut b = Env::new(config(Some(dir("refused")))).expect("env");
    b.reset(9).expect("reset");
    for heads in [
        vec![1, 0, 1, 1, 0, 0],    // a wrong head count
        vec![1, 2, 0, 0, 0, 0, 0], // an instrument outside the profile
        vec![1, 0, 3, 0, 0, 0, 0], // an offset outside the grid
        vec![8, 0, 0, 0, 0, 0, 0], // an unknown kind
    ] {
        let err = b
            .step(&[Action {
                agent: AGENT,
                heads,
            }])
            .expect_err("refused");
        assert!(matches!(err, EnvError::Action { .. }), "{err:?}");
    }
    assert!(matches!(b.step(&[]), Err(EnvError::Agents)));
    let mut j = 0;
    loop {
        let out = b
            .step(&[Action {
                agent: AGENT,
                heads: script(&b, j),
            }])
            .expect("step");
        j += 1;
        if out.end.is_some() {
            break;
        }
    }
    let hash = |e: &Env| {
        let m = e.last_episode().expect("ep").written.clone().expect("w").1;
        let r = m.results.expect("sealed");
        (r.input_hash, r.output_hash)
    };
    assert_eq!(hash(&a), hash(&b));
}

/// The gate profile with the spot quoted instead of the future.
fn spot_profile() -> Profile {
    let gate = gate_profile(MAX_STEPS).expect("gate");
    let mut rl = gate.rl().clone();
    rl.instruments[0].lot_size = Decimal::new(1, 3);
    rl.instruments[0].max_order_size = Decimal::ONE;
    rl.instruments[0].sizes_lots = vec![100, 500];
    // A penalty per taped rejection, so the reward carries it.
    rl.config = rl.config.with_invalid_action(
        market_maker_rs::rl::InvalidActionPolicy::Mask,
        Decimal::new(5, 1),
    );
    Profile::new(rl, vec![rm2::SPOT_ID, rm2::PERP_ID]).expect("spot profile")
}

#[test]
fn a_venue_refusal_is_a_taped_rejection() {
    // A one sided ask of 0.5 XYZ of spot at the mid, every step, on an
    // account with no XYZ: the core refuses it, and the refusal is taped and
    // reported, never dropped by the environment.
    let mut cfg = config(Some(dir("refusal")));
    cfg.profile = spot_profile();
    let mut env = Env::new(cfg).expect("env");
    episode(&mut env, 3, |_, _| vec![3, 0, 0, 0, 0, 1, 0]);
    let (path, _) = env.last_episode().expect("ep").written.clone().expect("w");
    let (replayed, outputs) = replay(&path).expect("replays");
    let rejected = outputs
        .iter()
        .filter(|(_, _, o)| {
            matches!(
                o,
                VenueOutput::Core(CoreOutput::Rejected { owner, .. }) if *owner == Owner::Agent(AGENT)
            )
        })
        .count();
    let given: u64 = env
        .last_episode()
        .expect("ep")
        .given
        .iter()
        .map(|g| g.reward.rejections)
        .sum();
    assert!(rejected > 0, "the core refused the orders");
    assert_eq!(u64::try_from(rejected).expect("u64"), given);
    // Each reward given, penalty included, recomputes from the replay.
    let penalty = env.profile().penalty();
    assert_eq!(penalty, Decimal::new(5, 1));
    let mut charged = false;
    for g in &env.last_episode().expect("ep").given {
        let (reward, _) = recompute(&outputs, g.agent, g.from, g.to, penalty, &replayed.refusals)
            .expect("recompute");
        assert_eq!(reward, g.reward);
        if g.reward.rejections > 0 {
            charged = true;
            assert_eq!(
                g.reward.reward,
                g.reward.after - g.reward.before - penalty * Decimal::from(g.reward.rejections)
            );
        }
    }
    assert!(charged, "some step was charged");
}

/// ADR 0016 section 9 test 5, first clause, on an episode: at each
/// decision `b_j`, the observed position of the quoted future is the sum of
/// the agent's fills whose reports were delivered before `b_j`. The
/// delivery instants are rebuilt from the replayed outputs with the R-M2
/// report router (outbound latency drawn from the agent's own stream), so
/// fills done but not delivered by `b_j` must not be seen.
#[test]
fn the_observed_position_is_the_delivered_fills() {
    use market_maker_rs::rl::FeatureId;
    use xynthex_driver::feed::ReportRouter;
    let mut env = Env::new(config(Some(dir("delivered")))).expect("env");
    let mut rng = Stream::new(77, StreamKey::new(Domain::AGENT, 2, 0));
    let position = env
        .profile()
        .spec()
        .observation
        .features
        .iter()
        .position(|f| f.id == FeatureId::Position)
        .expect("a position feature");
    let mut observed = Vec::new();
    let reset = env.reset(5).expect("reset");
    observed.push((reset.t, reset.agents[0].features[0].raw[position]));
    loop {
        let heads = random_heads(&env, &mut rng);
        let out = env
            .step(&[Action {
                agent: AGENT,
                heads,
            }])
            .expect("step");
        observed.push((out.t, out.agents[0].observation.features[0].raw[position]));
        if out.end.is_some() {
            break;
        }
    }
    let (path, _) = env.last_episode().expect("ep").written.clone().expect("w");
    let (replayed, _) = replay(&path).expect("replays");
    // Every output, input by input, on a fresh venue.
    let cfg = &replayed.config;
    let (mut venue, mut clock) = rm2::external_venue(cfg, &[]);
    let k = rm2::constants();
    let mut router = ReportRouter::new(k.report_latency.iter().copied(), cfg.seed).with_accounts(
        [rm2::MM, rm2::ARB, rm2::NOISE]
            .into_iter()
            .map(|a| (a, AgentId(a.get()))),
    );
    let mut fills: Vec<(SimTime, Decimal)> = Vec::new();
    for r in &replayed.recorded {
        if matches!(r.input, xynthex_core::venue::VenueInput::Stop) {
            break;
        }
        clock.set(r.key.t).expect("clock");
        let orders: Vec<CoreOutput> = venue
            .apply(xynthex_types::Seq(r.seq), r.key.t, &r.input)
            .into_iter()
            .filter_map(|o| match o {
                VenueOutput::Core(c) => Some(c),
                _ => None,
            })
            .collect();
        for (agent, at, report) in router.on_outputs(r.key.t, &orders).expect("router") {
            if let CoreOutput::Fill(f) = report
                && agent == AGENT
                && f.instrument == rm2::FUT_ID
            {
                let lots = Decimal::from(f.qty.0) * Decimal::new(1, 2);
                let signed = if f.side == xynthex_core::orders::Side::Buy {
                    lots
                } else {
                    -lots
                };
                fills.push((at, signed));
            }
        }
    }
    assert!(!fills.is_empty(), "the episode trades the future");
    for (b, seen) in observed {
        let delivered: Decimal = fills
            .iter()
            .filter(|(at, _)| *at < b)
            .map(|(_, q)| *q)
            .sum();
        assert_eq!(seen, Some(delivered), "position at {b:?}");
    }
}

#[test]
fn reset_abandons_a_running_episode() {
    let mut env = Env::new(config(Some(dir("abandon")))).expect("env");
    env.reset(11).expect("reset");
    env.step(&[Action {
        agent: AGENT,
        heads: vec![0, 0, 0, 0, 0, 0, 0],
    }])
    .expect("step");
    env.reset(12).expect("reset again");
    let ep = env.last_episode().expect("the first episode");
    assert_eq!(ep.seed, 11);
    let (path, m) = ep.written.clone().expect("written");
    assert_eq!(
        m.results.expect("sealed").lockstep.expect("outcome").end,
        Some(LockstepEnd::Abandoned)
    );
    replay(&path).expect("an abandoned episode replays too");
}

#[test]
fn the_episode_seed_is_the_core_stream_seed_of_its_domain() {
    // A known answer: EPISODE is domain 0x0100, owner 0, index k.
    assert_eq!(xynthex_rl::environment::EPISODE, Domain(0x0100));
    assert_eq!(
        episode_seed(42, 0),
        StreamKey::new(Domain(0x0100), 0, 0).stream_seed(42)
    );
    assert_eq!(episode_seed(42, 0), 7_078_271_868_570_737_361);
    assert_eq!(episode_seed(42, 1), 8_334_184_886_284_691_130);
}

#[test]
fn the_environment_refuses_a_step_off_the_view_grid_and_a_late_last_decision() {
    let gate = gate_profile(MAX_STEPS).expect("gate");
    let with = |step: Option<u64>, steps: u64| {
        let mut rl = gate.rl().clone();
        rl.step_ns = step;
        rl.max_steps = steps;
        let mut cfg = config(None);
        cfg.profile = Profile::new(rl, gate.venue().to_vec()).expect("profile");
        Env::new(cfg).err()
    };
    assert!(matches!(
        with(Some(1_500_000_000), MAX_STEPS),
        Some(EnvError::Invalid(_))
    ));
    assert!(matches!(
        with(Some(1_000_000), MAX_STEPS),
        Some(EnvError::Invalid(_))
    ));
    // The future expires at 15 min: 900 decisions of 1 s reach it.
    assert!(matches!(
        with(Some(1_000_000_000), 899),
        Some(EnvError::Invalid(_))
    ));
    assert!(with(Some(1_000_000_000), 800).is_none());
    // A profile whose tick is not the venue's.
    let mut rl = gate.rl().clone();
    rl.instruments[0].tick_size = Decimal::new(5, 2);
    let mut cfg = config(None);
    cfg.profile = Profile::new(rl, gate.venue().to_vec()).expect("profile");
    assert!(matches!(
        Env::new(cfg).err(),
        Some(EnvError::Profile(xynthex_rl::ProfileError::Venue(0)))
    ));
}
