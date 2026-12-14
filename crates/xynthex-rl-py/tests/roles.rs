//! XM6-09b: an evaluation role through the wrapped pool, without Python.
//! The rule `host-direct`, the policy board, the role and `training_ref`
//! in the manifest, the seed count, and the step info of a refusal.

use std::fs;
use std::path::PathBuf;

use xynthex_rl::tessera::{PoolError, SeedRule};
use xynthex_rl_py::{Config, Error, EvalRole, Pool};
use xynthex_tape::manifest::Manifest;
use xynthex_tape::run::MANIFEST;

const VALID: [i32; 7] = [1, 0, 0, 0, 0, 0, 0];
/// A quote on the hedge instrument: refused by the spec.
const INVALID: [i32; 7] = [1, 1, 0, 0, 0, 0, 0];

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("xynthex-rl-py-roles")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("test dir");
    d
}

fn trained(root: PathBuf) -> Config {
    Config {
        role: EvalRole::Trained,
        training_ref: Some([1; 32]),
        next_step: false,
        ..Config::new(2, 4, 1, 0, Some(root))
    }
}

fn row(a: [i32; 7], b: [i32; 7]) -> Vec<i32> {
    [a, b].concat()
}

#[test]
fn an_evaluation_role_runs_host_direct() {
    let root = dir("trained");
    let mut pool = Pool::new(&trained(root.clone())).expect("pool");
    assert!(
        matches!(
            pool.reset_seeded(Some(&[77])),
            Err(Error::Pool(PoolError::NoPolicy))
        ),
        "a reset before the policy"
    );
    pool.set_policy(&[[2; 32], [3; 32]]).expect("policy");
    pool.reset_seeded(Some(&[77])).expect("reset");
    for _ in 0..4 {
        pool.step(&row(VALID, VALID)).expect("step");
    }
    drop(pool);
    let runs: Vec<PathBuf> = fs::read_dir(root.join("0"))
        .expect("instance dir")
        .map(|e| e.expect("entry").path())
        .collect();
    assert_eq!(runs.len(), 1, "{runs:?}");
    let bytes = fs::read(runs[0].join(MANIFEST)).expect("manifest");
    let (m, _) = Manifest::from_file(&bytes).expect("decode");
    assert_eq!(m.run.seed, 77, "host-direct: the seed given");
    let l = m.lockstep.expect("lockstep group");
    assert_eq!(l.role, EvalRole::Trained);
    assert_eq!(l.training_ref, Some([1; 32]));
    assert!(m.results.is_some(), "sealed");
}

#[test]
fn an_evaluation_reset_needs_one_seed_per_instance() {
    let mut pool = Pool::new(&trained(dir("seeds"))).expect("pool");
    pool.set_policy(&[[2; 32], [3; 32]]).expect("policy");
    assert!(matches!(
        pool.reset_seeded(Some(&[1, 2])),
        Err(Error::Config(_))
    ));
    assert!(matches!(pool.reset_seeded(None), Err(Error::Config(_))));
    assert!(matches!(pool.reset_all(), Err(Error::Config(_))));
}

#[test]
fn a_role_without_training_ref_is_refused() {
    let cfg = Config {
        training_ref: None,
        ..trained(dir("noref"))
    };
    assert!(matches!(Pool::new(&cfg), Err(Error::Config(_))));
}

#[test]
fn the_step_info_names_the_refused_slot() {
    let mut pool = Pool::new(&trained(dir("info"))).expect("pool");
    pool.set_policy(&[[2; 32], [3; 32]]).expect("policy");
    let reset = pool.reset_seeded(Some(&[5])).expect("reset");
    assert!(reset.info.iter().all(Option::is_none), "{:?}", reset.info);
    let s = pool
        .step(&row(INVALID, VALID))
        .expect("a refusal is not an error");
    assert_eq!(s.info.len(), 2);
    assert!(
        s.info[0].as_ref().is_some_and(|i| i.refused.is_some()),
        "{:?}",
        s.info
    );
    assert!(
        s.info[1].as_ref().is_some_and(|i| i.refused.is_none()),
        "{:?}",
        s.info
    );
    let again = pool.reset_seeded(Some(&[5])).expect("reset");
    assert!(again.info.iter().all(Option::is_none), "{:?}", again.info);
}

#[test]
fn the_seed_rule_of_each_role() {
    let rule = |role| {
        Config {
            role,
            ..Config::new(1, 4, 1, 0, None)
        }
        .seed_rule()
    };
    assert_eq!(
        Config::new(1, 4, 1, 0, None).seed_rule(),
        SeedRule::HostEpisodeSeed
    );
    assert_eq!(rule(EvalRole::Training), SeedRule::HostEpisodeSeed);
    for role in [
        EvalRole::Baseline,
        EvalRole::Control,
        EvalRole::Trained,
        EvalRole::NoiseFloor,
        EvalRole::Tuning,
    ] {
        assert_eq!(rule(role), SeedRule::HostDirect, "{role:?}");
    }
}
