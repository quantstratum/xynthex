//! XM6-09a (XM5-15 acceptance): the action rows of
//! `tests/fixtures/parity.json` sent from Rust, through `Env::step` and
//! through the pool the Python binding wraps, seal the fixture's tape
//! hashes and refusals. `python/tests/test_parity.py` sends the same rows
//! from Python through the wheel and checks the same fixture.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use xynthex_rl::{Action, Env, episode_seed};
use xynthex_rl_py::{Config, Pool, Sealed, env_config, sealed};

struct Fixture {
    cfg: Config,
    actions: Vec<Vec<i32>>,
    want: Sealed,
}

fn fixture(run_dir: &Path) -> Fixture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/parity.json");
    let v: Value = serde_json::from_slice(&fs::read(path).expect("fixture")).expect("json");
    let n = |k: &str| v[k].as_u64().expect(k);
    let actions = v["actions"]
        .as_array()
        .expect("actions")
        .iter()
        .map(|r| {
            r.as_array()
                .expect("row")
                .iter()
                .map(|h| i32::try_from(h.as_i64().expect("head")).expect("i32"))
                .collect()
        })
        .collect();
    let refusals = v["refusals"]
        .as_array()
        .expect("refusals")
        .iter()
        .map(|p| {
            let u = |i: usize| p[i].as_u64().expect("pair");
            (u32::try_from(u(0)).expect("agent"), u(1))
        })
        .collect();
    Fixture {
        cfg: Config::new(
            usize::try_from(n("agents")).expect("agents"),
            n("max_steps"),
            1,
            n("seed"),
            Some(run_dir.to_path_buf()),
        ),
        actions,
        want: Sealed {
            input_hash: v["input_hash"].as_str().expect("input").to_owned(),
            output_hash: v["output_hash"].as_str().expect("output").to_owned(),
            refusals,
        },
    }
}

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("xynthex-rl-py-parity")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("test dir");
    d
}

/// Each step's observations and rewards, flat `[A, ..]` and `[A]`.
type Trace = Vec<(Vec<f32>, Vec<f32>)>;

/// The rows `actions` (each `[A, heads]`) sent through `Env::step` from the
/// run seed of instance 0, episode 0 of a pool of `cfg`.
fn env_episode(cfg: &Config, actions: &[Vec<i32>]) -> (Trace, Sealed) {
    let mut env = Env::new(env_config(cfg).expect("config")).expect("env");
    // Instance 0, episode 0 of the pool: rule `host-episode-seed`.
    env.reset(episode_seed(cfg.seed, 0)).expect("reset");
    let agents = env.controlled();
    let mut trace = Vec::new();
    for row in actions {
        let actions: Vec<Action> = agents
            .iter()
            .zip(row.chunks_exact(row.len() / agents.len()))
            .map(|(agent, heads)| Action {
                agent: *agent,
                heads: heads
                    .iter()
                    .map(|h| usize::try_from(*h).expect("head"))
                    .collect(),
            })
            .collect();
        let out = env.step(&actions).expect("step");
        trace.push((
            out.agents
                .iter()
                .flat_map(|a| a.observation.values.iter().copied())
                .collect(),
            out.agents.iter().map(|a| a.reward_f32).collect(),
        ));
    }
    let written = env
        .last_episode()
        .and_then(|e| e.written.as_ref())
        .map(|(d, _)| d.clone())
        .expect("written");
    (trace, sealed(&written).expect("sealed"))
}

/// The same rows through the pool the Python binding wraps, one instance.
fn pool_episode(cfg: &Config, root: &Path, actions: &[Vec<i32>]) -> (Trace, Sealed) {
    let mut pool = Pool::new(cfg).expect("pool");
    let reset = pool.reset_all().expect("reset");
    assert_eq!(reset.observations.len() % pool.agents(), 0);
    let last = actions.len() - 1;
    let mut trace = Vec::new();
    for (j, row) in actions.iter().enumerate() {
        let s = pool.step(row).expect("a refused action is not an error");
        assert_eq!(s.truncated, vec![j == last; pool.agents()], "step {j}");
        assert_eq!(s.aborted, vec![false]);
        assert_eq!(s.rewards.len(), pool.agents());
        assert_eq!(s.observations.len(), reset.observations.len(), "step {j}");
        trace.push((s.observations, s.rewards));
    }
    drop(pool);
    (trace, sealed(&root.join("0").join("0")).expect("sealed"))
}

#[test]
fn rust_env_step_seals_the_fixture() {
    let root = dir("env");
    let f = fixture(&root);
    let (_, got) = env_episode(&f.cfg, &f.actions);
    assert_eq!(got, f.want);
}

#[test]
fn the_wrapped_pool_seals_the_fixture() {
    let root = dir("pool");
    let f = fixture(&root);
    let (pool, got) = pool_episode(&f.cfg, &root, &f.actions);
    assert_eq!(got, f.want);
    let (env, _) = env_episode(
        &Config {
            run_dir: Some(dir("pool-env")),
            ..f.cfg.clone()
        },
        &f.actions,
    );
    assert_eq!(pool, env, "observations and rewards per step");
}

#[test]
fn two_agents_seal_what_env_step_seals() {
    let root = dir("pair");
    let mut cfg = fixture(&root).cfg;
    cfg.agents = 2;
    // Agent 2 takes the fixture's rows; agent 3 quotes, refused at step 5.
    let f = fixture(&root);
    let actions: Vec<Vec<i32>> = f
        .actions
        .iter()
        .enumerate()
        .map(|(j, row)| {
            let second: Vec<i32> = if j == 5 {
                vec![1, 1, 0, 0, 0, 0, 0]
            } else {
                vec![1, 0, 0, 0, 0, 0, 0]
            };
            [row.clone(), second].concat()
        })
        .collect();
    let (pool, pool_sealed) = pool_episode(&cfg, &root, &actions);
    let env_root = dir("pair-env");
    cfg.run_dir = Some(env_root);
    let (env, env_sealed) = env_episode(&cfg, &actions);
    assert_eq!(pool_sealed, env_sealed);
    assert_eq!(
        pool_sealed.refusals.len(),
        3,
        "two of agent 2, one of agent 3"
    );
    assert_eq!(pool, env, "observations and rewards per step");
}

#[test]
fn the_wrapper_refuses_what_it_cannot_map() {
    let root = dir("refuse");
    let mut cfg = fixture(&root).cfg;
    cfg.agents = 3;
    assert!(Pool::new(&cfg).is_err(), "3 agents");
    cfg.agents = 1;
    cfg.num_envs = 0;
    assert!(Pool::new(&cfg).is_err(), "no instance");
    cfg.num_envs = 1;
    let mut pool = Pool::new(&cfg).expect("pool");
    pool.reset_all().expect("reset");
    assert!(pool.step(&[1, 0]).is_err(), "short row");
    assert!(
        pool.set_policy(&[[0; 32], [1; 32]]).is_err(),
        "two hashes, one agent"
    );
}
