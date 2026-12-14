//! ADR 0016 section 15: a joint action inside the `MultiDiscrete` space
//! whose heads the spec refuses is a refused action. The agent submits
//! nothing, the refusal is taped in the manifest and charged as a
//! rejection, the episode continues, and the replay recomputes each reward.

use market_maker_rs::rl::InvalidActionPolicy;
use rust_decimal::Decimal;
use std::path::PathBuf;
use tessera_rl_core::EpisodeEnd;
use xynthex_rl::replay::{recompute_for, replay};
use xynthex_rl::{Action, Env, EnvConfig, Profile, UNMAPPED, decide_action, gate_profile};
use xynthex_scenarios::rm2::{self, Rm2Config};
use xynthex_tape::manifest::{EvalRole, Manifest};
use xynthex_types::{AccountId, AgentId, SimTime};

const STEPS: u64 = 10;
const FIRST: AgentId = AgentId(2);
const SECOND: AgentId = AgentId(3);
/// A quote on the hedge instrument: every head inside its size, a
/// combination the spec refuses.
const INVALID: [usize; 7] = [1, 1, 0, 0, 0, 0, 0];
/// A hedge on the quoted instrument: inside the space, refused by the spec.
const HEDGE_ON_QUOTED: [usize; 7] = [4, 0, 0, 0, 0, 0, 0];
/// The tightest symmetric quote on the quoted instrument.
const VALID: [usize; 7] = [1, 0, 0, 0, 0, 0, 0];

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("xynthex-rl-refused")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("test dir");
    d
}

/// The gate profile with a penalty of 0.5 per taped rejection.
fn penalised() -> Profile {
    let gate = gate_profile(STEPS).expect("gate");
    let mut rl = gate.rl().clone();
    rl.config = rl
        .config
        .with_invalid_action(InvalidActionPolicy::Mask, Decimal::new(5, 1));
    Profile::new(rl, gate.venue().to_vec()).expect("profile")
}

fn config(name: &str, profile: Profile, second: bool) -> EnvConfig {
    let mut base = Rm2Config::short(0);
    base.arbitrageur = false;
    if second {
        base.noise_every = 0;
    }
    EnvConfig {
        scenario: xynthex_rl::host::Scenario::Rm2(base),
        profile,
        run_dir: Some(dir(name)),
        role: EvalRole::Training,
        training_ref: None,
        policy_hash: [7; 32],
        second_agent: second,
        rate_limit: None,
        direct_view: false,
    }
}

/// Runs one episode where `heads(agent, j)` is each agent's action at step
/// `j`; returns the decision instants.
fn run(env: &mut Env, seed: u64, heads: impl Fn(AgentId, u64) -> Vec<usize>) -> Vec<SimTime> {
    let reset = env.reset(seed).expect("reset");
    let mut instants = vec![reset.t];
    let mut j = 0;
    loop {
        let actions: Vec<Action> = env
            .controlled()
            .into_iter()
            .map(|agent| Action {
                agent,
                heads: heads(agent, j),
            })
            .collect();
        let out = env
            .step(&actions)
            .expect("a refused action is not an error");
        for a in &out.agents {
            let refused = heads(a.observation.agent, j) != VALID;
            assert_eq!(a.info.refused.is_some(), refused);
            if refused {
                assert!(a.info.commands.is_empty(), "nothing submitted");
            }
        }
        instants.push(out.t);
        j += 1;
        if out.end.is_some() {
            assert_eq!(out.end, Some(EpisodeEnd::Truncated));
            break;
        }
    }
    assert_eq!(j, STEPS, "the episode continues to truncation");
    instants
}

fn written(env: &Env) -> (PathBuf, Manifest) {
    env.last_episode()
        .expect("episode")
        .written
        .clone()
        .expect("written")
}

/// Each reward given recomputes from the replay, refusals included, and is
/// `after - before - penalty * rejections`.
fn recomputes(env: &Env, accounts: &[AccountId]) {
    let (path, _) = written(env);
    let (replayed, outputs) = replay(&path).expect("replays");
    let penalty = env.profile().penalty();
    for g in &env.last_episode().expect("episode").given {
        let (reward, flag) = recompute_for(
            &outputs,
            g.agent,
            accounts,
            g.from,
            g.to,
            penalty,
            &replayed.refusals,
        )
        .expect("recompute");
        assert_eq!(reward, g.reward, "{:?} at {:?}", g.agent, g.to);
        assert_eq!(flag, g.end == Some(EpisodeEnd::Terminated));
        assert_eq!(
            g.reward.reward,
            g.reward.after - g.reward.before - penalty * Decimal::from(g.reward.rejections)
        );
    }
}

#[test]
fn a_refused_action_continues_the_episode_with_the_penalty() {
    let mut env = Env::new(config("one", penalised(), false)).expect("env");
    let refused_at = [0, 3];
    let b = run(&mut env, 4, |_, j| {
        if refused_at.contains(&j) {
            INVALID.to_vec()
        } else {
            VALID.to_vec()
        }
    });
    let ep = env.last_episode().expect("episode");
    for (j, g) in ep.given.iter().enumerate() {
        let charged = u64::from(refused_at.contains(&u64::try_from(j).expect("u64")));
        assert_eq!(g.reward.refusals, charged, "step {j}");
        assert!(g.reward.rejections >= charged);
    }
    let (_, manifest) = written(&env);
    let taped: Vec<(u32, SimTime)> = manifest.refusals.expect("taped").as_slice().to_vec();
    assert_eq!(taped, vec![(FIRST.0, b[0]), (FIRST.0, b[3])]);
    recomputes(&env, &[AccountId(FIRST.0)]);
}

#[test]
fn each_agent_is_charged_its_own_refusal() {
    let mut env = Env::new(config("two", penalised(), true)).expect("env");
    assert_eq!(env.controlled(), vec![FIRST, SECOND]);
    let b = run(&mut env, 1, |agent, j| {
        if (agent == FIRST && j == 1) || (agent == SECOND && j == 2) {
            INVALID.to_vec()
        } else {
            VALID.to_vec()
        }
    });
    let ep = env.last_episode().expect("episode");
    let refusals = |a: AgentId| -> Vec<SimTime> {
        ep.given
            .iter()
            .filter(|g| g.agent == a && g.reward.refusals > 0)
            .map(|g| g.from)
            .collect()
    };
    assert_eq!(refusals(FIRST), vec![b[1]]);
    assert_eq!(refusals(SECOND), vec![b[2]]);
    let (_, manifest) = written(&env);
    let taped: Vec<(u32, SimTime)> = manifest.refusals.expect("taped").as_slice().to_vec();
    assert_eq!(taped, vec![(FIRST.0, b[1]), (SECOND.0, b[2])]);
    recomputes(&env, &[rm2::ARB, rm2::NOISE]);
}

#[test]
fn an_episode_without_refusals_tapes_none() {
    let mut env = Env::new(config("none", penalised(), false)).expect("env");
    run(&mut env, 4, |_, _| VALID.to_vec());
    let (path, manifest) = written(&env);
    assert!(manifest.refusals.is_none());
    let (replayed, _) = replay(&path).expect("replays");
    assert!(replayed.refusals.is_empty());
    recomputes(&env, &[AccountId(FIRST.0)]);
}

/// Two agents refused at the given steps, in any order of agent and
/// instant: the taped list is sorted by agent, then instant, and each
/// agent is charged exactly its own refusals.
fn two_agents(name: &str, first: &[u64], second: &[u64]) {
    let mut env = Env::new(config(name, penalised(), true)).expect("env");
    let b = run(&mut env, 1, |agent, j| {
        let at = if agent == FIRST { first } else { second };
        if at.contains(&j) {
            INVALID.to_vec()
        } else {
            VALID.to_vec()
        }
    });
    let ep = env.last_episode().expect("episode");
    let charged = |a: AgentId| -> Vec<SimTime> {
        ep.given
            .iter()
            .filter(|g| g.agent == a && g.reward.refusals > 0)
            .map(|g| g.from)
            .collect()
    };
    let at = |js: &[u64]| -> Vec<SimTime> {
        js.iter()
            .map(|j| b[usize::try_from(*j).expect("usize")])
            .collect()
    };
    assert_eq!(charged(FIRST), at(first));
    assert_eq!(charged(SECOND), at(second));
    let mut want: Vec<(u32, SimTime)> = at(first).into_iter().map(|t| (FIRST.0, t)).collect();
    want.extend(at(second).into_iter().map(|t| (SECOND.0, t)));
    let (_, manifest) = written(&env);
    assert_eq!(
        manifest.refusals.expect("taped").as_slice(),
        want.as_slice()
    );
    recomputes(&env, &[rm2::ARB, rm2::NOISE]);
}

#[test]
fn a_second_agent_refused_before_the_first_seals() {
    two_agents("second-first", &[2], &[1]);
}

#[test]
fn both_agents_refused_at_the_same_steps_seal() {
    two_agents("both", &[1, 2], &[1, 2]);
}

#[test]
fn a_hedge_on_the_quoted_instrument_is_refused() {
    let mut env = Env::new(config("hedge", penalised(), false)).expect("env");
    let b = run(&mut env, 4, |_, j| {
        if j == 0 {
            HEDGE_ON_QUOTED.to_vec()
        } else {
            VALID.to_vec()
        }
    });
    let (_, manifest) = written(&env);
    assert_eq!(
        manifest.refusals.expect("taped").as_slice(),
        &[(FIRST.0, b[0])]
    );
    recomputes(&env, &[AccountId(FIRST.0)]);
}

/// A kind the spec offers and the environment does not map (the expiring
/// quote) is a refused action. `Profile::new` refuses a profile offering
/// it, so the decision is checked on the spec directly.
#[test]
fn a_kind_the_environment_does_not_map_is_refused() {
    let gate = gate_profile(STEPS).expect("gate");
    let mut rl = gate.rl().clone();
    rl.config = rl
        .config
        .with_quote_lives(market_maker_rs::rl::QuoteLives::new(&[1]).expect("lives"));
    let spec = rl.spec().expect("spec");
    let unmapped = (0..16)
        .map(|kind| vec![kind, 0, 0, 0, 0, 0, 0])
        .find(|heads| decide_action(&spec, heads) == Err(UNMAPPED.to_owned()))
        .expect("the expiring quote decodes and is not mapped");
    assert!(spec.decode_action(&unmapped).is_ok());
    assert!(decide_action(&spec, &VALID).is_ok());
}
