//! XM6-10c: the options environment behind the pool the Python binding
//! wraps. The action rows of `tests/fixtures/options_parity.json` sent
//! through `OptionsEnv::step` and through the wrapped pool (`env:
//! options`, a library row) seal the fixture's tape hashes and refusals;
//! `python/tests/test_parity.py` sends the same rows from Python through
//! the wheel and checks the same fixture. The selector names the five
//! library rows and the feedback term, and the step info carries
//! `OptionsInfo`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use xynthex_rl::options_env::OptionsEnv;
use xynthex_rl::{Action, episode_seed};
use xynthex_rl_py::{
    Config, Environment, Feedback, OPTIONS1_ID, OPTIONS2_ID, Pool, Row, Sealed, linear_impact,
    options_config, sealed,
};

struct Fixture {
    cfg: Config,
    actions: Vec<Vec<i32>>,
    want: Sealed,
}

fn fixture(run_dir: &Path) -> Fixture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/options_parity.json");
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
    let row = Row::from_name(v["scenario"].as_str().expect("scenario")).expect("row");
    Fixture {
        cfg: Config {
            env: Environment::Options {
                row,
                feedback: Feedback::Exogenous,
            },
            ..Config::new(
                usize::try_from(n("agents")).expect("agents"),
                n("max_steps"),
                1,
                n("seed"),
                Some(run_dir.to_path_buf()),
            )
        },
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
        .join("xynthex-rl-py-options-parity")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("test dir");
    d
}

/// Each step's observations and rewards, flat `[A, ..]` and `[A]`.
type Trace = Vec<(Vec<f32>, Vec<f32>)>;

fn env_episode(cfg: &Config, actions: &[Vec<i32>]) -> (Trace, Sealed) {
    let mut env = OptionsEnv::new(options_config(cfg).expect("config")).expect("env");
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
                .flat_map(|a| a.observation.observation.values.iter().copied())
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

fn pool_episode(cfg: &Config, root: &Path, actions: &[Vec<i32>]) -> (Trace, Sealed) {
    let mut pool = Pool::new(cfg).expect("pool");
    let reset = pool.reset_all().expect("reset");
    assert_eq!(reset.observations.len(), pool.agents() * 274);
    let last = actions.len() - 1;
    let mut trace = Vec::new();
    for (j, row) in actions.iter().enumerate() {
        let s = pool.step(row).expect("a refused row is not an error");
        assert_eq!(s.truncated, vec![j == last; pool.agents()], "step {j}");
        assert_eq!(s.aborted, vec![false]);
        let o: Vec<_> = s
            .info
            .iter()
            .map(|i| {
                i.as_ref()
                    .and_then(|i| i.options.clone())
                    .expect("OptionsInfo")
            })
            .collect();
        // Slot 0 quotes slot 0 (refused at step 1); slot 1 holds.
        if j == 1 {
            assert_eq!(o[0], Default::default(), "a refused row sends nothing");
        } else {
            assert!(o[0].instrument.is_some() && !o[0].empty_slot, "{j}: {o:?}");
        }
        assert_eq!((o[1].instrument, o[1].commands), (None, 0), "{j}: {o:?}");
        trace.push((s.observations, s.rewards));
    }
    drop(pool);
    (trace, sealed(&root.join("0").join("0")).expect("sealed"))
}

#[test]
fn the_pool_and_the_environment_seal_the_fixture() {
    let root = dir("pool");
    let f = fixture(&root);
    let (pool, got) = pool_episode(&f.cfg, &root, &f.actions);
    let env_root = dir("env");
    let (env, from_env) = env_episode(
        &Config {
            run_dir: Some(env_root),
            ..f.cfg.clone()
        },
        &f.actions,
    );
    assert_eq!(got, from_env, "pool and environment");
    assert_eq!(pool, env, "observations and rewards per step");
    assert_eq!(got, f.want, "the fixture");
}

#[test]
fn the_selector_names_the_rows_and_the_feedback() {
    for row in Row::ALL {
        assert_eq!(Row::from_name(row.name()), Some(row));
        for agents in [1, 2] {
            let cfg = Config {
                env: Environment::Options {
                    row,
                    feedback: Feedback::Exogenous,
                },
                ..Config::new(agents, 4, 1, 0, None)
            };
            let pool = Pool::new(&cfg).expect("pool");
            let id = if agents == 1 {
                OPTIONS1_ID
            } else {
                OPTIONS2_ID
            };
            assert_eq!(pool.env_id(), id);
            assert_eq!(pool.observation_len(), 274);
            assert_eq!(pool.action_nvec(), &[6, 21, 4, 4, 4]);
        }
    }
    assert_eq!(Row::from_name("r-full"), None);
    // The feedback run of XM6-13: the term is in the configuration each
    // instance runs, so in its manifest and scenario hash.
    let feedback = linear_impact("0.00001", "0.01").expect("term");
    assert!(matches!(feedback, Feedback::LinearImpact(_)));
    let cfg = Config {
        env: Environment::Options {
            row: Row::JumpCrash,
            feedback,
        },
        ..Config::new(2, 4, 1, 0, None)
    };
    assert_eq!(
        options_config(&cfg).expect("config").scenario.feedback,
        feedback
    );
    Pool::new(&cfg).expect("a feedback pool");
    assert!(linear_impact("x", "0.01").is_err());
    assert!(linear_impact("0", "0.01").is_err());
    assert!(linear_impact("0.00001", "3").is_err());
    // What a training block records (DES-REG 12.1), at the gate.
    let pool = Pool::new(&cfg).expect("pool");
    assert_eq!(pool.penalty().to_string(), "0");
    // The options reward is over OPTIONS_F32_UNIT (XM6-10d), not the hedge
    // profile's unit.
    assert_eq!(pool.f32_unit(), xynthex_rl::options_env::OPTIONS_F32_UNIT);
    assert_eq!(pool.f32_unit().to_string(), "10");
}
