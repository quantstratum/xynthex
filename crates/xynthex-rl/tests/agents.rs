//! ADR 0016 section 9, the part XM5-14b carries: test 7 (two controlled
//! agents), the rate limit case of test 4, the `DirectView` and funding
//! clauses of test 5, and the policy hash per episode (section 7).

use market_maker_rs::rl::{FeatureId, RlAction};
use rust_decimal::Decimal;
use std::path::PathBuf;
use tessera_rl_core::EpisodeEnd;
use xynthex_core::orders::Owner;
use xynthex_core::outputs::{AdmissionReject, CoreOutput, RejectReason, ReplaceReject};
use xynthex_core::risk::RateLimit;
use xynthex_core::venue::VenueOutput;
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_rl::replay::{recompute_for, replay};
use xynthex_rl::{
    Action, Env, EnvConfig, EnvError, POLICY_DOMAIN, Profile, gate_profile, policy_hash,
};
use xynthex_scenarios::rm2::{self, Rm2Config};
use xynthex_scenarios::run_files::{CONFIG_SCHEMA_LOCKSTEP, CONFIG_SCHEMA_LOCKSTEP_EXT};
use xynthex_tape::manifest::EvalRole;
use xynthex_types::{AccountId, AgentId, SimDuration, SimTime};

const FIRST: AgentId = AgentId(2);
const SECOND: AgentId = AgentId(3);
const SEC: u64 = 1_000_000_000;

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("xynthex-rl-14b")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("test dir");
    d
}

fn config(run_dir: Option<PathBuf>, max_steps: u64) -> EnvConfig {
    let mut base = Rm2Config::short(0);
    base.arbitrageur = false;
    EnvConfig {
        scenario: xynthex_rl::host::Scenario::Rm2(base),
        profile: gate_profile(max_steps).expect("gate profile"),
        run_dir,
        role: EvalRole::Training,
        training_ref: None,
        policy_hash: [7; 32],
        second_agent: false,
        rate_limit: None,
        direct_view: false,
    }
}

/// The first head row whose decoded action matches `want`.
fn row(env: &Env, instrument: usize, want: impl Fn(&RlAction) -> bool) -> Vec<usize> {
    let spec = env.profile().spec();
    for kind in 0..16 {
        let heads = vec![kind, instrument, 0, 0, 0, 0, 0];
        if let Ok(d) = spec.decode_action(&heads)
            && want(&d.action)
        {
            return heads;
        }
    }
    panic!("no such row");
}

/// The gate profile with the spot quoted instead of the future, and a
/// penalty per taped rejection (as `env.rs`).
fn spot_profile(max_steps: u64) -> Profile {
    let gate = gate_profile(max_steps).expect("gate");
    let mut rl = gate.rl().clone();
    rl.instruments[0].lot_size = Decimal::new(1, 3);
    rl.instruments[0].max_order_size = Decimal::ONE;
    rl.instruments[0].sizes_lots = vec![100, 500];
    rl.config = rl.config.with_invalid_action(
        market_maker_rs::rl::InvalidActionPolicy::Mask,
        Decimal::new(5, 1),
    );
    Profile::new(rl, vec![rm2::SPOT_ID, rm2::PERP_ID]).expect("spot profile")
}

/// A uniform row among those the space decodes (as `env.rs`).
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

/// Test 7: two controlled agents. Each batch holds both, in slot order;
/// `step` takes exactly that set; each agent has its own reward, which
/// recomputes from the replay on its own account; the manifest carries each
/// agent's policy hash of the episode (section 7).
#[test]
fn two_controlled_agents_batches_slots_and_rewards() {
    const STEPS: u64 = 20;
    let mut cfg = config(Some(dir("two")), STEPS);
    cfg.profile = spot_profile(STEPS);
    cfg.second_agent = true;
    // The second agent takes the noise trader's account.
    let refused = Env::new(cfg.clone()).err();
    assert!(
        matches!(refused, Some(EnvError::Scenario(_))),
        "{refused:?}"
    );
    if let xynthex_rl::host::Scenario::Rm2(b) = &mut cfg.scenario {
        b.noise_every = 0;
    }
    let mut env = Env::new(cfg).expect("env");
    assert_eq!(env.controlled(), vec![FIRST, SECOND]);

    let h2 = policy_hash(&[1.0, 2.0]);
    let h3 = policy_hash(&[3.0]);
    assert!(matches!(
        env.reset_with_policy(1, &[(FIRST, h2)]),
        Err(EnvError::Policy)
    ));
    assert!(matches!(
        env.reset_with_policy(1, &[(FIRST, h2), (AgentId(9), h3)]),
        Err(EnvError::Policy)
    ));
    // A repeated id, even with the right agents present.
    assert!(matches!(
        env.reset_with_policy(1, &[(FIRST, h2), (SECOND, h3), (FIRST, h3)]),
        Err(EnvError::Policy)
    ));
    assert!(matches!(
        env.reset_with_policy(1, &[(FIRST, h2), (FIRST, h3)]),
        Err(EnvError::Policy)
    ));
    let reset = env
        .reset_with_policy(1, &[(FIRST, h2), (SECOND, h3)])
        .expect("reset");
    assert_eq!(env.policy().get(&SECOND), Some(&h3));
    let ids: Vec<AgentId> = reset.agents.iter().map(|a| a.agent).collect();
    assert_eq!(ids, vec![FIRST, SECOND], "one batch, ascending");
    for (i, a) in reset.agents.iter().enumerate() {
        assert_eq!(a.slot.index(), i);
    }

    let hold = row(&env, 0, |a| matches!(a, RlAction::Hold));
    // Not exactly the batch: refused, nothing submitted.
    for wrong in [
        vec![Action {
            agent: FIRST,
            heads: hold.clone(),
        }],
        vec![
            Action {
                agent: SECOND,
                heads: hold.clone(),
            },
            Action {
                agent: FIRST,
                heads: hold.clone(),
            },
        ],
    ] {
        assert_eq!(env.step(&wrong).err(), Some(EnvError::Agents));
    }

    // Agent 2 plays a random policy; agent 3 offers 0.5 XYZ of spot at the
    // mid every step from an account with no XYZ, which the core refuses.
    let mut rng2 = Stream::new(5, StreamKey::new(Domain::AGENT, 2, 0));
    let ask = vec![3, 0, 0, 0, 0, 1, 0];
    let mut steps = 0;
    loop {
        let actions = vec![
            Action {
                agent: FIRST,
                heads: random_heads(&env, &mut rng2),
            },
            Action {
                agent: SECOND,
                heads: ask.clone(),
            },
        ];
        let out = env.step(&actions).expect("step");
        steps += 1;
        let ids: Vec<AgentId> = out.agents.iter().map(|a| a.observation.agent).collect();
        assert_eq!(ids, vec![FIRST, SECOND]);
        if out.end.is_some() {
            assert_eq!(out.end, Some(EpisodeEnd::Truncated));
            break;
        }
    }
    assert_eq!(steps, STEPS);

    let ep = env.last_episode().expect("episode").clone();
    assert_eq!(ep.given.len(), 2 * usize::try_from(STEPS).expect("usize"));
    for pair in ep.given.chunks(2) {
        assert_eq!((pair[0].agent, pair[1].agent), (FIRST, SECOND));
        assert_eq!((pair[0].from, pair[0].to), (pair[1].from, pair[1].to));
    }
    let (path, manifest) = ep.written.clone().expect("written");
    assert_eq!(manifest.agents.version, CONFIG_SCHEMA_LOCKSTEP_EXT);
    let group = manifest.lockstep.clone().expect("lockstep group");
    assert_eq!(group.agents.as_slice(), &[(2, h2), (3, h3)]);
    let (replayed, outputs) = replay(&path).expect("replays");
    assert!(replayed.config.controlled.as_ref().expect("c").second);
    let accounts = [rm2::ARB, rm2::NOISE];
    let penalty = env.profile().penalty();
    for g in &ep.given {
        let (reward, flag) = recompute_for(
            &outputs,
            g.agent,
            &accounts,
            g.from,
            g.to,
            penalty,
            &replayed.refusals,
        )
        .expect("recompute");
        assert_eq!(reward, g.reward, "{:?} at {:?}", g.agent, g.to);
        assert_eq!(flag, g.end == Some(EpisodeEnd::Terminated));
    }
    // Each agent's reward is its own: it is charged exactly its own taped
    // refusals.
    let rejections = |a: AgentId| -> u64 {
        ep.given
            .iter()
            .filter(|g| g.agent == a)
            .map(|g| g.reward.rejections)
            .sum()
    };
    let refused = |a: AgentId| {
        outputs
            .iter()
            .filter(|(_, _, o)| {
                matches!(o, VenueOutput::Core(CoreOutput::Rejected { owner, .. })
                    if *owner == Owner::Agent(a))
            })
            .count()
    };
    assert!(refused(SECOND) > 0, "agent 3's asks were refused");
    for a in [FIRST, SECOND] {
        assert_eq!(rejections(a), u64::try_from(refused(a)).expect("u64"));
    }
    assert_ne!(rejections(FIRST), rejections(SECOND));
    assert!(ep.given.chunks(2).any(|p| p[0].reward != p[1].reward));

    // The next episode carries the policy hash its learner emits then.
    let h2b = policy_hash(&[1.5, 2.0]);
    env.reset_with_policy(2, &[(FIRST, h2b), (SECOND, h3)])
        .expect("reset");
    env.step(&[
        Action {
            agent: FIRST,
            heads: hold.clone(),
        },
        Action {
            agent: SECOND,
            heads: hold,
        },
    ])
    .expect("step");
    env.reset(3).expect("abandons the second");
    let (_, m) = env.last_episode().expect("ep").written.clone().expect("w");
    assert_eq!(
        m.lockstep.expect("group").agents.as_slice(),
        &[(2, h2b), (3, h3)]
    );
}

/// Test 4, the rate limit case: a quote of two `New`s every second against
/// a limit of three orders in two seconds. The limit is per owner, so the
/// market maker meets it too; it still quotes enough for a touch. The
/// agent's refusals are taped `RateLimited` rejections, counted in the
/// reward, never an environment error.
#[test]
fn a_rate_limit_is_a_taped_rejection() {
    const STEPS: u64 = 30;
    let mut cfg = config(Some(dir("rate")), STEPS);
    cfg.rate_limit = Some(RateLimit {
        window: SimDuration(2 * SEC),
        max_orders: 3,
    });
    let mut env = Env::new(cfg).expect("env");
    let quote = row(&env, 0, |a| matches!(a, RlAction::Quote { .. }));
    env.reset(4).expect("reset");
    loop {
        let out = env
            .step(&[Action {
                agent: FIRST,
                heads: quote.clone(),
            }])
            .expect("a rate limited submit is not an error");
        if out.end.is_some() {
            break;
        }
    }
    let ep = env.last_episode().expect("ep");
    let (path, manifest) = ep.written.clone().expect("w");
    assert_eq!(manifest.agents.version, CONFIG_SCHEMA_LOCKSTEP_EXT);
    let (replayed, outputs) = replay(&path).expect("replays");
    assert_eq!(
        replayed.config.controlled.as_ref().expect("c").rate_limit,
        Some(RateLimit {
            window: SimDuration(2 * SEC),
            max_orders: 3
        })
    );
    let limited = outputs
        .iter()
        .filter(|(_, _, o)| match o {
            VenueOutput::Core(CoreOutput::Rejected {
                owner,
                reason: RejectReason::Admission(AdmissionReject::RateLimited),
                ..
            }) => *owner == Owner::Agent(FIRST),
            VenueOutput::Core(CoreOutput::ReplaceRejected {
                owner,
                reason: ReplaceReject::Admission(AdmissionReject::RateLimited),
                ..
            }) => *owner == Owner::Agent(FIRST),
            _ => false,
        })
        .count();
    assert!(limited > 0, "the venue rate limited the agent");
    // The reward charges exactly the agent's taped refusals, the rate
    // limited ones among them (a quote at a whole tick mid can also meet
    // self trade prevention), as test 7.
    let refused = outputs
        .iter()
        .filter(|(_, _, o)| {
            matches!(o, VenueOutput::Core(
                CoreOutput::Rejected { owner, .. }
                | CoreOutput::ReplaceRejected { owner, .. }
                | CoreOutput::CancelRejected { owner, .. },
            ) if *owner == Owner::Agent(FIRST))
        })
        .count();
    let given: u64 = ep.given.iter().map(|g| g.reward.rejections).sum();
    assert_eq!(given, u64::try_from(refused).expect("u64"));
    let penalty = env.profile().penalty();
    for g in &ep.given {
        let (reward, _) = recompute_for(
            &outputs,
            g.agent,
            &[rm2::ARB],
            g.from,
            g.to,
            penalty,
            &replayed.refusals,
        )
        .expect("r");
        assert_eq!(reward, g.reward);
    }
}

/// Without a second agent or a rate limit the run keeps config schema 9.
#[test]
fn a_plain_run_keeps_schema_9() {
    let mut env = Env::new(config(Some(dir("plain")), 2)).expect("env");
    env.reset(1).expect("reset");
    env.reset(2).expect("reset");
    let (_, m) = env.last_episode().expect("ep").written.clone().expect("w");
    assert_eq!(m.agents.version, CONFIG_SCHEMA_LOCKSTEP);
    assert_eq!(
        m.lockstep.expect("group").agents.as_slice(),
        &[(2, [7; 32])]
    );
}

/// Test 5: a controlled agent with `DirectView` is refused.
#[test]
fn direct_view_is_refused() {
    let mut cfg = config(None, 2);
    cfg.direct_view = true;
    assert_eq!(Env::new(cfg).err(), Some(EnvError::DirectView));
}

/// Test 5, the funding clause (ADR 0016 section 12): a funding flow of the
/// agent's account enters its view only at its delayed delivery, never at
/// the funding instant itself, and equals the flow the ledger booked.
#[test]
fn funding_enters_the_view_only_at_its_delivery() {
    const STEPS: u64 = 140;
    let mut cfg = config(Some(dir("funding")), STEPS);
    // Funding every minute, the premium interval.
    if let xynthex_rl::host::Scenario::Rm2(b) = &mut cfg.scenario {
        b.funding = SimDuration(60 * SEC);
    }
    let mut env = Env::new(cfg).expect("env");
    // Quotes of 100 lots (1 XYZ) until the future position reaches one
    // perpetual lot, then a hedge of one lot on the perpetual, then holds.
    let mut quote = row(&env, 0, |a| matches!(a, RlAction::Quote { .. }));
    quote[4] = 1;
    quote[5] = 1;
    let hedge = row(&env, 1, |a| matches!(a, RlAction::Hedge { .. }));
    let hold = row(&env, 0, |a| matches!(a, RlAction::Hold));
    let position = env
        .profile()
        .spec()
        .observation
        .features
        .iter()
        .position(|f| f.id == FeatureId::Position)
        .expect("position");
    let reset = env.reset(9).expect("reset");
    let mut obs = reset.agents[0].features.clone();
    let mut seen: Vec<(SimTime, usize)> = vec![(reset.t, 0)];
    loop {
        let fut = obs[0].raw[position].unwrap_or_default();
        let perp = obs[1].raw[position].unwrap_or_default();
        let heads = if perp.is_zero() && fut.abs() < Decimal::ONE {
            quote.clone()
        } else if perp.is_zero() {
            hedge.clone()
        } else {
            hold.clone()
        };
        let out = env
            .step(&[Action {
                agent: FIRST,
                heads,
            }])
            .expect("step");
        obs = out.agents[0].observation.features.clone();
        let n = env.account_view(FIRST).map_or(0, |v| v.funding().len());
        seen.push((out.t, n));
        if out.end.is_some() {
            break;
        }
    }
    let ep = env.last_episode().expect("ep");
    let (path, _) = ep.written.clone().expect("w");
    let (replayed, _) = replay(&path).expect("replays");
    // The ledger's flows for the account, from the replayed venue.
    let (mut venue, mut clock) = rm2::external_venue(&replayed.config, &[]);
    let mut booked = Vec::new();
    for r in &replayed.recorded {
        if matches!(r.input, xynthex_core::venue::VenueInput::Stop) {
            break;
        }
        clock.set(r.key.t).expect("clock");
        for o in venue.apply(xynthex_types::Seq(r.seq), r.key.t, &r.input) {
            if let VenueOutput::Funding(f) = o
                && let xynthex_core::ledger::LedgerInput::CcpFlows { flows, .. } = &f.input
            {
                booked.extend(
                    flows
                        .iter()
                        .filter(|fl| fl.account == AccountId(FIRST.0))
                        .map(|fl| (f.t, fl.clone())),
                );
            }
        }
    }
    assert!(
        !booked.is_empty(),
        "the account held the perpetual at a funding"
    );
    let latency = rm2::constants().marks_latency;
    for (b, n) in &seen {
        let delivered = booked
            .iter()
            .filter(|(t, _)| t.checked_add(latency).expect("t") < *b)
            .count();
        assert_eq!(*n, delivered, "funding flows seen at {b:?}");
    }
    // At the funding instant itself the flow is not yet seen.
    let (t_f, _) = &booked[0];
    let at = seen
        .iter()
        .find(|(b, _)| b == t_f)
        .expect("a decision at t_f");
    let before = booked.iter().filter(|(t, _)| t < t_f).count();
    assert_eq!(at.1, before);
    let view: Vec<_> = booked.iter().map(|(t, f)| (*t, f.clone())).collect();
    assert_eq!(
        env.account_view(FIRST).map(|v| v.funding().to_vec()),
        Some(view)
    );
}

/// The policy hash (ADR 0016 section 7): BLAKE3 of the domain tag as an
/// `xenc` string, then each parameter as `f32` little endian.
#[test]
fn the_policy_hash_is_its_definition() {
    let params = [0.5_f32, -1.25, 3.0];
    let mut bytes = xynthex_types::xenc::to_bytes(POLICY_DOMAIN).expect("xenc");
    for p in params {
        bytes.extend_from_slice(&p.to_le_bytes());
    }
    assert_eq!(policy_hash(&params), *blake3::hash(&bytes).as_bytes());
    assert_ne!(policy_hash(&params), policy_hash(&[0.5, -1.25]));
    assert_eq!(POLICY_DOMAIN, "xynthex-rl/1 policy");
}
