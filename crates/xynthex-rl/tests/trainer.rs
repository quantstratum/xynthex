//! The training block validation of XM5-16 (ADR 0016 section 9, "XM5-16
//! carries"): every missing or out of range value is refused before any
//! episode runs; the seed rule and the disjointness of the seed sets; the
//! learner's policy.

use rust_decimal::Decimal;
use std::path::PathBuf;
use xynthex_kernels::rng::{Stream, StreamKey};
use xynthex_registry::training::{Direction, TrainingBlock};
use xynthex_rl::episode_seed;
use xynthex_rl::trainer::{
    EXPLORE, HarnessError, Policy, TrainerParams, gate_block, running_target, train, validate,
};

fn block() -> TrainingBlock {
    gate_block(
        11,
        (1_001..=1_010).collect(),
        (2_001..=2_010).collect(),
        4,
        "x86_64-linux",
    )
    .expect("block")
}

fn field(alter: impl FnOnce(&mut TrainingBlock)) -> &'static str {
    let mut b = block();
    alter(&mut b);
    match validate(&b) {
        Err(HarnessError::Block { field, .. }) => field,
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn the_gate_block_validates() {
    let v = validate(&block()).expect("valid");
    assert_eq!(v.params, TrainerParams::gate());
    assert_eq!(v.training_ref, block().training_ref().expect("ref"));
}

/// A field and the change that puts it out of range.
type Case = (&'static str, Box<dyn FnOnce(&mut TrainingBlock)>);

#[test]
fn each_out_of_range_field_is_refused() {
    let params = |alter: &dyn Fn(&mut TrainerParams)| {
        let mut p = TrainerParams::gate();
        alter(&mut p);
        p.to_bytes().expect("encodes")
    };
    let cases: Vec<Case> = vec![
        ("scenario_hash", Box::new(|b| b.scenario_hash = [0; 32])),
        ("direction", Box::new(|b| b.direction = Direction::Lower)),
        ("seed_rule", Box::new(|b| b.seed_rule = "other".to_owned())),
        ("n_eval", Box::new(|b| b.n_eval = 9)),
        ("n_train", Box::new(|b| b.n_train = 0)),
        ("n_act", Box::new(|b| b.n_act = 0)),
        ("n_fill", Box::new(|b| b.n_fill = 0)),
        (
            "eval_seeds",
            Box::new(|b| b.eval_seeds[1] = b.eval_seeds[0]),
        ),
        (
            "noise_seeds",
            Box::new(|b| b.noise_seeds[1] = b.noise_seeds[0]),
        ),
        ("eval_seeds", Box::new(|b| b.n_eval = 11)),
        (
            "eval_seeds",
            Box::new(|b| {
                b.eval_seeds.pop();
            }),
        ),
        (
            "noise_seeds",
            Box::new(|b| {
                b.noise_seeds.pop();
            }),
        ),
        (
            "noise_seeds",
            Box::new(|b| b.noise_seeds[0] = b.eval_seeds[0]),
        ),
        (
            "training_seed",
            Box::new(|b| b.eval_seeds[0] = episode_seed(b.training_seed, 3)),
        ),
        (
            "training_seed",
            Box::new(|b| b.noise_seeds[0] = episode_seed(b.training_seed, 0)),
        ),
        ("baseline", Box::new(|b| b.baseline = String::new())),
        ("baseline_hash", Box::new(|b| b.baseline_hash = [0; 32])),
        ("score", Box::new(|b| b.score = "fill_ratio".to_owned())),
        ("account", Box::new(|b| b.account = 1)),
        ("m_learn", Box::new(|b| b.m_learn = Decimal::new(199, 2))),
        ("m_learn", Box::new(|b| b.m_learn = Decimal::new(2001, 3))),
        ("target", Box::new(|b| b.target = String::new())),
        ("profile", Box::new(|b| b.profile = String::new())),
        ("spec_id", Box::new(|b| b.spec_id = String::new())),
        ("trainer", Box::new(|b| b.trainer = String::new())),
        (
            "trainer_version",
            Box::new(|b| b.trainer_version = "0.0.0".to_owned()),
        ),
        ("trainer_params", Box::new(|b| b.trainer_params = vec![])),
        (
            "trainer_params",
            Box::new(move |b| b.trainer_params = params(&|p| p.learning_rate = 0.0_f32.to_bits())),
        ),
        (
            "trainer_params",
            Box::new(move |b| {
                b.trainer_params = params(&|p| p.learning_rate = 100.5_f32.to_bits())
            }),
        ),
        (
            "trainer_params",
            Box::new(move |b| b.trainer_params = params(&|p| p.learning_rate = f32::NAN.to_bits())),
        ),
        (
            "trainer_params",
            Box::new(move |b| b.trainer_params = params(&|p| p.max_steps = 0)),
        ),
        (
            "trainer_params",
            Box::new(move |b| b.trainer_params = params(&|p| p.macros.truncate(1))),
        ),
        (
            "trainer_params",
            Box::new(move |b| b.trainer_params = params(&|p| p.macros[0][0] = 9)),
        ),
        // An expiring quote (kind 7) is not offered by the gate profile.
        (
            "trainer_params",
            Box::new(move |b| {
                b.trainer_params = params(&|p| p.macros[0] = vec![7, 0, 0, 0, 0, 0, 0])
            }),
        ),
        // Another max_steps gives another SpecId.
        (
            "spec_id",
            Box::new(move |b| b.trainer_params = params(&|p| p.max_steps = 21)),
        ),
    ];
    for (want, alter) in cases {
        assert_eq!(field(alter), want);
    }
}

#[test]
fn a_refused_block_runs_no_episode() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("trainer-refused");
    let _ = std::fs::remove_dir_all(&root);
    let mut b = block();
    b.n_eval = 9;
    assert!(matches!(
        train(&b, &root),
        Err(HarnessError::Block {
            field: "n_eval",
            ..
        })
    ));
    assert!(!root.exists(), "nothing written");
    // A block for another target than this build's runs nothing either.
    let mut b = block();
    b.target = if running_target() == "x86_64-linux" {
        "aarch64-macos".to_owned()
    } else {
        "x86_64-linux".to_owned()
    };
    assert!(matches!(train(&b, &root), Err(HarnessError::Target { .. })));
    assert!(!root.exists(), "nothing written");
}

#[test]
fn the_policy_samples_learns_and_hashes() {
    let mut p = Policy::uniform(4);
    let before = p.hash();
    let probs = p.probabilities();
    assert!(probs.iter().all(|v| (*v - 0.25).abs() < 1e-6));
    // Macro 2 pays, the others lose.
    for _ in 0..50 {
        let steps: Vec<(usize, f32)> = (0..4)
            .map(|a| (a, if a == 2 { 1.0 } else { -1.0 }))
            .collect();
        p.update(&steps, 0.0, 0.5).expect("finite");
    }
    assert_ne!(p.hash(), before);
    assert!(p.probabilities()[2] > 0.9);
    let mut a = Stream::new(11, StreamKey::new(EXPLORE, 0, 0));
    let mut b = Stream::new(11, StreamKey::new(EXPLORE, 0, 0));
    let xs: Vec<usize> = (0..20).map(|_| p.sample(&mut a).expect("finite")).collect();
    let ys: Vec<usize> = (0..20).map(|_| p.sample(&mut b).expect("finite")).collect();
    assert_eq!(xs, ys, "the same stream gives the same draws");
}

#[test]
fn non_finite_logits_are_refused() {
    let mut p = Policy::uniform(2);
    let before = p.clone();
    let steps = [(0, f32::MAX), (1, -f32::MAX)];
    assert!(matches!(
        p.update(&steps, 0.0, 100.0),
        Err(HarnessError::NonFinite(_))
    ));
    assert_eq!(p, before, "unchanged");
    let bad = Policy {
        logits: vec![0.0, f32::NAN],
    };
    let mut rng = Stream::new(1, StreamKey::new(EXPLORE, 0, 0));
    assert!(matches!(
        bad.sample(&mut rng),
        Err(HarnessError::NonFinite(_))
    ));
}
