//! XM6-10c: the options environment behind the pool. `OptionsEnv` has what
//! `Env` has (the common core): per episode policy hashes, counter
//! directories, `note_refusals` and `step_refusing`, `scenario_hash`,
//! `is_finished` and the `AgentSlot` in the observation; the host ids
//! `xynthex/Options1-v1` and `xynthex/Options2-v1` with the spaces of the
//! options profile; and a pool episode with a refused row, resent as `Hold`,
//! seals the tape and the refusals of the same rows sent through
//! `OptionsEnv::step`.

use std::collections::BTreeMap;
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use tessera_rl_core::space::Space;
use tessera_rl_core::{EpisodeEnd, HostEnvironment, TurnStructure};
use tessera_rl_engine::{AutoReset, PoolOptions, Reseed};
use tessera_rl_num::identity::Seed;
use xynthex_rl::options_env::{OptionsEnv, OptionsEnvConfig, options_hold_heads};
use xynthex_rl::tessera::{
    OPTIONS1_ID, OPTIONS2_ID, OptionsConfig, OptionsHost, OptionsPool, OptionsStepInfo, SeedRule,
};
use xynthex_rl::{Action, EnvError, episode_seed};
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_tape::manifest::{EvalRole, Manifest};
use xynthex_tape::run::MANIFEST;
use xynthex_types::AgentId;

const STEPS: u64 = 4;
const SEED: u64 = 4;
/// A two sided quote on slot 0, the tightest offsets, the smallest size.
const QUOTE: [usize; 5] = [1, 0, 0, 0, 0];
/// `Hold`.
const HOLD: [usize; 5] = [0, 0, 0, 0, 0];
/// A hedge on an option slot: inside the space, refused by the profile.
const REFUSED: [usize; 5] = [4, 0, 0, 0, 0];

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("xynthex-rl-options-host")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("test dir");
    d
}

fn config(agents: u32, run_dir: Option<PathBuf>) -> OptionsEnvConfig {
    let mut cfg =
        OptionsEnvConfig::gate(RFullConfig::jump_crash(0), STEPS, agents).expect("config");
    cfg.run_dir = run_dir;
    cfg.role = EvalRole::None;
    cfg
}

fn manifest(dir: &Path) -> Manifest {
    let bytes = fs::read(dir.join(MANIFEST)).expect("manifest");
    Manifest::from_file(&bytes).expect("decodes").0
}

/// The sealed hashes and refusals of a run directory.
fn sealed(dir: &Path) -> ([u8; 32], [u8; 32], Vec<(u32, u64)>) {
    let m = manifest(dir);
    let r = m.results.as_ref().expect("sealed");
    let refusals = m
        .refusals
        .as_ref()
        .map(|r| r.as_slice().iter().map(|(a, t)| (*a, t.0)).collect())
        .unwrap_or_default();
    (r.input_hash, r.output_hash, refusals)
}

/// Agent `k`'s row at step `j`: agent 0 is refused at step 1.
fn heads(j: u64, k: usize) -> [usize; 5] {
    match (j, k) {
        (1, 0) => REFUSED,
        (_, 0) => QUOTE,
        _ => HOLD,
    }
}

#[test]
fn the_options_ids_and_spaces() {
    assert_eq!(<OptionsHost<1> as HostEnvironment>::ENV_ID, OPTIONS1_ID);
    assert_eq!(<OptionsHost<2> as HostEnvironment>::ENV_ID, OPTIONS2_ID);
    assert_eq!(<OptionsHost<2> as HostEnvironment>::MAX_AGENTS, 2);
    const {
        assert!(<OptionsHost<1> as HostEnvironment>::VALIDATES);
        assert!(!<OptionsHost<1> as HostEnvironment>::MASKS);
    }
    assert!(matches!(
        <OptionsHost<2> as HostEnvironment>::TURNS,
        TurnStructure::Mixed
    ));
    let cfg = OptionsConfig::new(config(2, None), SeedRule::HostEpisodeSeed);
    // `Box[observation_len]`, 274 at the gate: 20 slots of 13 features, the
    // hedge lane's 11 and 3 agent features.
    let Space::Box { shape, .. } =
        <OptionsHost<2> as HostEnvironment>::observation_space(&cfg).expect("space")
    else {
        panic!("not a Box");
    };
    assert_eq!(shape, vec![274]);
    let Space::MultiDiscrete { nvec } =
        <OptionsHost<2> as HostEnvironment>::action_space(&cfg).expect("space")
    else {
        panic!("not MultiDiscrete");
    };
    let sizes = cfg.env.mapping.profile.action_head_sizes();
    assert_eq!(
        nvec,
        sizes
            .iter()
            .map(|n| u32::try_from(*n).expect("u32"))
            .collect::<Vec<_>>()
    );
    // The resend placeholder: `Hold` on slot 0, accepted by the profile.
    assert_eq!(
        options_hold_heads(&cfg.env.mapping.profile).expect("hold"),
        HOLD.to_vec()
    );
}

/// What `Env` has: per episode policy hashes in the manifest, counter
/// directories, `step_refusing` and `note_refusals` taped, a scenario hash
/// free of the seed, `is_finished`, and the slots in the observation.
#[test]
fn the_options_environment_has_what_env_has() {
    let root = dir("core");
    let mut env = OptionsEnv::new(config(2, Some(root.clone())))
        .expect("env")
        .with_counter_dirs();
    let hash = env.scenario_hash().expect("hash");
    let agents = env.controlled();
    assert_eq!(agents, vec![AgentId(41), AgentId(42)]);
    // A policy that does not name each agent once is refused.
    assert_eq!(
        env.reset_with_policy(1, &[(agents[0], [1; 32])]).err(),
        Some(EnvError::Policy)
    );
    let policy = [(agents[0], [1; 32]), (agents[1], [2; 32])];
    let reset = env.reset_with_policy(SEED, &policy).expect("reset");
    assert!(!env.is_finished());
    for (i, o) in reset.agents.iter().enumerate() {
        assert_eq!(o.agent, agents[i]);
        assert_eq!(o.slot.index(), i);
    }
    // Agent 0 refused by the hook at the first decision, agent 1 quotes.
    let refused = BTreeMap::from([(agents[0], "refused action".to_owned())]);
    let act = |k: usize, h: [usize; 5]| Action {
        agent: agents[k],
        heads: h.to_vec(),
    };
    let out = env
        .step_refusing(&[act(0, QUOTE), act(1, QUOTE)], &refused)
        .expect("step");
    assert_eq!(
        out.agents[0].info.refused.as_deref(),
        Some("refused action")
    );
    assert!(out.agents[1].info.refused.is_none());
    assert_eq!(out.agents[0].reward.refusals, 1);
    let t = out.t;
    // A refusal noted at the open decision is taped by the reset over it.
    env.note_refusals(&[agents[1], AgentId(9)]);
    env.reset(SEED + 1).expect("second reset");
    let m = manifest(&root.join("0"));
    let group = m.lockstep.as_ref().expect("group");
    assert_eq!(group.agents.as_slice(), &[(41, [1; 32]), (42, [2; 32])][..]);
    let refusals: Vec<(u32, u64)> = m
        .refusals
        .as_ref()
        .expect("refusals")
        .as_slice()
        .iter()
        .map(|(a, t)| (*a, t.0))
        .collect();
    assert_eq!(refusals.len(), 2, "{refusals:?}");
    assert!(refusals.contains(&(42, t.0)), "{refusals:?}");
    // The second episode runs to its truncation with the configured hash.
    let mut end = None;
    while end.is_none() {
        end = env.step(&[act(0, HOLD), act(1, HOLD)]).expect("step").end;
    }
    assert_eq!(end, Some(EpisodeEnd::Truncated));
    assert!(env.is_finished());
    assert!(matches!(
        env.step(&[act(0, HOLD), act(1, HOLD)]),
        Err(EnvError::Finished)
    ));
    let group = manifest(&root.join("1")).lockstep.expect("group");
    assert_eq!(group.agents.as_slice(), &[(41, [0; 32]), (42, [0; 32])][..]);
    assert_eq!(env.scenario_hash().expect("hash"), hash);
}

/// The same rows through the pool, whose refused row is resent as `Hold`,
/// and through `OptionsEnv::step` from the run seed of rule
/// `host-episode-seed` seal the same tape and refusals; the pool reports
/// the options mapping's info.
#[test]
fn a_pool_episode_seals_the_tape_of_the_same_rows_through_the_environment() {
    let root = dir("pool");
    let runs = root.join("pool");
    let mut pool =
        OptionsPool::<2>::new(config(2, Some(runs.clone())), SeedRule::HostEpisodeSeed, {
            let mut o = PoolOptions::new(NonZeroU32::new(1).expect("n"), Seed::new(SEED));
            o.auto_reset = AutoReset::Disabled;
            o
        })
        .expect("pool");
    assert_eq!(pool.hold(), &[0, 0, 0, 0, 0]);
    let agents = pool.controlled().to_vec();
    pool.reset_all(Reseed::Keep).expect("reset");
    let mut pool_rewards = Vec::new();
    for j in 0..STEPS {
        let row: Vec<i32> = (0..2)
            .flat_map(|k| heads(j, k))
            .map(|h| i32::try_from(h).expect("i32"))
            .collect();
        let out = pool.step(&row).expect("a refused row is not an error");
        assert_eq!(out.episode_truncated()[0].get(), j + 1 == STEPS);
        assert!(!out.aborted()[0].get());
        pool_rewards.push(out.rewards().to_vec());
        let info = pool.step_info(0);
        let a0 = info[0].as_ref().expect("acted");
        assert_eq!(a0.refused.is_some(), j == 1, "step {j}");
        let o = a0.options.as_ref().expect("the options info");
        if j == 1 {
            assert_eq!(
                *o,
                OptionsStepInfo::default(),
                "a refused row sends nothing"
            );
        } else {
            assert!(o.instrument.is_some() && !o.empty_slot, "step {j}: {o:?}");
        }
        if j == 0 {
            assert_eq!(o.commands, 2);
        }
    }
    drop(pool);
    let from_pool = sealed(&runs.join("0").join("0"));
    assert_eq!(from_pool.2.len(), 1, "one refusal taped");

    fs::create_dir_all(root.join("env")).expect("env dir");
    let mut env = OptionsEnv::new(config(2, Some(root.join("env")))).expect("env");
    env.reset(episode_seed(SEED, 0)).expect("reset");
    let mut env_rewards = Vec::new();
    for j in 0..STEPS {
        let actions: Vec<Action> = agents
            .iter()
            .enumerate()
            .map(|(k, a)| Action {
                agent: *a,
                heads: heads(j, k).to_vec(),
            })
            .collect();
        let out = env.step(&actions).expect("step");
        env_rewards.push(out.agents.iter().map(|a| a.reward_f32).collect::<Vec<_>>());
    }
    let written = env
        .last_episode()
        .and_then(|e| e.written.as_ref())
        .map(|(d, _)| d.clone())
        .expect("written");
    assert_eq!(sealed(&written), from_pool);
    assert_eq!(env_rewards, pool_rewards);
}

/// The training shape XM6-11 uses: `OptionsPool<2>`,
/// two instances, `NextStep`, role `Training` with the policy board, a
/// hedge profile with penalty 0.5, two episodes, refused rows past
/// instance 0, against `OptionsEnv::reset_with_policy` and `step`.
mod training_shape {
    use market_maker_rs::rl::InvalidActionPolicy;
    use rust_decimal::Decimal;
    use std::fs;
    use std::num::NonZeroU32;
    use std::path::{Path, PathBuf};
    use tessera_rl_engine::{AutoReset, PoolOptions, Reseed};
    use tessera_rl_num::identity::Seed;
    use xynthex_rl::core_env::Mapping;
    use xynthex_rl::options_env::{OptionsEnv, OptionsEnvConfig};
    use xynthex_rl::tessera::{OptionsPool, SeedRule};
    use xynthex_rl::{Action, Profile, episode_seed, rfull_gate_profile};
    use xynthex_scenarios::rfull::RFullConfig;
    use xynthex_tape::manifest::{EvalRole, Manifest};
    use xynthex_tape::run::MANIFEST;

    const STEPS: u64 = 4;
    const SEED: u64 = 4;
    const EPISODES: usize = 2;
    const QUOTE: [usize; 5] = [1, 0, 0, 0, 0];
    const REFUSED: [usize; 5] = [4, 0, 0, 0, 0];
    const HEDGE: [usize; 5] = [4, 20, 0, 0, 0];
    const POLICY: [u8; 32] = [5; 32];

    fn dir(name: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("xynthex-rl-probe-10c")
            .join(name);
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("test dir");
        d
    }

    fn penalised() -> Profile {
        let gate = rfull_gate_profile(STEPS).expect("gate");
        let mut rl = gate.rl().clone();
        rl.config = rl
            .config
            .with_invalid_action(InvalidActionPolicy::Mask, Decimal::new(5, 1));
        Profile::new(rl, gate.venue().to_vec()).expect("profile")
    }

    fn config(run_dir: &Path) -> OptionsEnvConfig {
        let mut cfg = OptionsEnvConfig::gate(RFullConfig::jump_crash(0), STEPS, 2).expect("config");
        cfg.hedge = penalised();
        cfg.run_dir = Some(run_dir.to_path_buf());
        cfg.role = EvalRole::Training;
        cfg.training_ref = Some([9; 32]);
        cfg
    }

    fn refused(i: usize, j: u64, k: usize) -> bool {
        matches!((i, j, k), (0, 1, 0) | (1, 1, 0) | (1, 1, 1) | (1, 2, 1))
    }

    fn heads(i: usize, j: u64, k: usize) -> [usize; 5] {
        if refused(i, j, k) {
            REFUSED
        } else if j == 3 && k == 0 {
            HEDGE
        } else {
            QUOTE
        }
    }

    fn manifest(dir: &Path) -> Manifest {
        let bytes = fs::read(dir.join(MANIFEST)).expect("manifest");
        Manifest::from_file(&bytes).expect("decodes").0
    }

    fn sealed(m: &Manifest) -> ([u8; 32], [u8; 32], Vec<(u32, u64)>) {
        let r = m.results.as_ref().expect("sealed");
        let refusals = m
            .refusals
            .as_ref()
            .map(|r| r.as_slice().iter().map(|(a, t)| (*a, t.0)).collect())
            .unwrap_or_default();
        (r.input_hash, r.output_hash, refusals)
    }

    #[test]
    #[expect(
        clippy::needless_range_loop,
        reason = "instances, episodes and slots index several tables at once"
    )]
    fn the_training_shape_of_the_options_pool() {
        let root = dir("training");
        let runs = root.join("pool");
        let mut o = PoolOptions::new(NonZeroU32::new(2).expect("n"), Seed::new(SEED));
        o.auto_reset = AutoReset::NextStep;
        let mut pool =
            OptionsPool::<2>::new(config(&runs), SeedRule::HostEpisodeSeed, o).expect("pool");
        assert_eq!(pool.mapping().penalty(), Decimal::new(5, 1));
        let agents = pool.controlled().to_vec();
        assert!(pool.reset_all(Reseed::Keep).is_err(), "no policy set");
        pool.set_policy(&[(agents[0], POLICY), (agents[1], POLICY)])
            .expect("policy");
        pool.reset_all(Reseed::Keep).expect("reset");
        let mut pool_rewards = vec![vec![Vec::new(); EPISODES]; 2];
        for k in 0..EPISODES {
            if k > 0 {
                pool.step(&[0; 20]).expect("auto-reset");
            }
            for j in 0..STEPS {
                let actions: Vec<i32> = (0..2)
                    .flat_map(|i| (0..2).flat_map(move |a| heads(i, j, a)))
                    .map(|h| i32::try_from(h).expect("i32"))
                    .collect();
                let out = pool.step(&actions).expect("a refused row is not an error");
                let rewards = out.rewards().to_vec();
                for i in 0..2 {
                    assert_eq!(out.episode_truncated()[i].get(), j + 1 == STEPS);
                    assert!(!out.aborted()[i].get(), "no abort");
                    pool_rewards[i][k].push(rewards[i * 2..i * 2 + 2].to_vec());
                }
                for i in 0..2 {
                    let info = pool.step_info(i);
                    for a in 0..2 {
                        let s = info[a].as_ref().expect("acted");
                        assert_eq!(s.refused.is_some(), refused(i, j, a), "{i} {j} {a}");
                        let opt = s.options.as_ref().expect("options");
                        if refused(i, j, a) {
                            assert_eq!(opt.commands, 0);
                            assert_eq!(opt.instrument, None);
                        } else {
                            assert!(opt.instrument.is_some(), "{i} {j} {a} {opt:?}");
                        }
                    }
                }
            }
        }
        assert_eq!(pool.pool().aborts(), 0);
        drop(pool);

        for i in 0..2usize {
            for k in 0..EPISODES {
                let ours = manifest(&runs.join(i.to_string()).join(k.to_string()));
                let rust = root.join(format!("rust-{i}-{k}"));
                fs::create_dir_all(&rust).expect("dir");
                let mut env = OptionsEnv::new(config(&rust)).expect("env");
                let policy = [(agents[0], POLICY), (agents[1], POLICY)];
                env.reset_with_policy(
                    episode_seed(SEED + i as u64, u32::try_from(k).expect("u32")),
                    &policy,
                )
                .expect("reset");
                let mut rewards = Vec::new();
                let mut charged = 0;
                for j in 0..STEPS {
                    let actions: Vec<Action> = agents
                        .iter()
                        .enumerate()
                        .map(|(a, id)| Action {
                            agent: *id,
                            heads: heads(i, j, a).to_vec(),
                        })
                        .collect();
                    let out = env.step(&actions).expect("step");
                    charged += out.agents.iter().map(|a| a.reward.refusals).sum::<u64>();
                    rewards.push(out.agents.iter().map(|a| a.reward_f32).collect::<Vec<_>>());
                }
                let theirs = env
                    .last_episode()
                    .and_then(|e| e.written.as_ref())
                    .map(|(d, _)| manifest(d))
                    .expect("written");
                assert_eq!(sealed(&ours), sealed(&theirs), "{i} {k}");
                assert_eq!(pool_rewards[i][k], rewards, "{i} {k}");
                let want = if i == 0 { 1 } else { 3 };
                assert_eq!(sealed(&ours).2.len(), want, "{i} {k}");
                assert_eq!(charged, want as u64);
                let group = ours.lockstep.as_ref().expect("group");
                assert_eq!(
                    group.agents.as_slice(),
                    &[(agents[0].0, POLICY), (agents[1].0, POLICY)][..]
                );
                assert_eq!(group.role, EvalRole::Training);
            }
        }
    }
}
