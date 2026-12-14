//! The short training run of XM5-16 (X-M5 plan 6.1; ADR 0016 sections 7
//! to 9): the harness validates the block, runs the training and the three
//! evaluations and the noise floor in lockstep, every episode is added to
//! a registry, and `add-training` records the scores and the verdict,
//! which `reproduce` recomputes from the tapes. Also the agreement of the
//! episode seed domain between `xynthex-rl` and `xynthex-registry`.

use std::fs;
use std::path::{Path, PathBuf};

use xynthex_driver::scheduler::{Paced, ScriptedWall, Speed};
use xynthex_registry::training::round_score;
use xynthex_registry::training::{TRAINING, TrainingRecord};
use xynthex_registry::{Registry, RunningBuild, Selection};
use xynthex_rl::trainer::{
    GATE_TRAINING, HarnessError, TrainingRun, episode_figures, gate_block, register,
    running_target, train,
};
use xynthex_scenarios::rm2::START;
use xynthex_scenarios::run_files::{
    config_of, fingerprint_input, replay_dir_with_mode, running_build,
};
use xynthex_tape::manifest::Manifest;
use xynthex_tape::run::MANIFEST;
use xynthex_types::Decimal;

/// The commit the stubbed clean build claims: a test checkout is often
/// dirty, and `add` refuses a dirty build.
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// Training episodes: the gate's.
const N_TRAIN: u64 = GATE_TRAINING.n_train;

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("training-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("scratch");
    d
}

fn clean() -> RunningBuild {
    let fingerprint = fingerprint_input();
    let mut build = running_build(&fingerprint);
    build.git_commit = COMMIT.to_owned();
    build.dirty = false;
    RunningBuild { fingerprint, build }
}

/// Stamps every episode with the stubbed clean build.
fn stamp(run: &TrainingRun) {
    for ep in &run.episodes {
        let path = ep.dir.join(MANIFEST);
        let (mut m, _) = Manifest::from_file(&fs::read(&path).expect("manifest")).expect("decodes");
        m.build.git_commit = COMMIT.to_owned();
        m.build.dirty = false;
        fs::write(&path, m.to_file().expect("encodes").0).expect("write");
    }
}

#[test]
fn a_short_training_run_trains_and_is_added_with_add_training() {
    if packaged() {
        eprintln!("skipped from a .crate: registry add refuses a packaged build");
        return;
    }
    let base = scratch("run");
    let block = gate_block(
        GATE_TRAINING.training_seed,
        GATE_TRAINING.eval_seeds.collect(),
        GATE_TRAINING.noise_seeds.collect(),
        N_TRAIN,
        &running_target(),
    )
    .expect("block");
    let run = train(&block, &base.join("runs")).expect("trains");
    assert_eq!(
        run.episodes.len(),
        usize::try_from(N_TRAIN).expect("usize") + 40
    );
    assert_ne!(run.before.hash(), run.after.hash());
    stamp(&run);
    // `register` refuses episodes of another target than the block's.
    let mut other = run.clone();
    other.block.target = "elsewhere".to_owned();
    let scratch_reg = Registry::new(base.join("other"));
    scratch_reg.init().expect("init");
    assert!(matches!(
        register(&scratch_reg, &other, &clean(), &base.join("other-out")),
        Err(HarnessError::Target { .. })
    ));
    let reg = Registry::new(base.join("registry"));
    reg.init().expect("init");
    let out = base.join("trainer");
    register(&reg, &run, &clean(), &out).expect("registered");
    let id = reg.add_training(&out).expect("add-training");
    reg.verify(&[], false).expect("verifies");
    let (rec, _) =
        TrainingRecord::from_file(&fs::read(reg.training_dir(&id).join(TRAINING)).expect("record"))
            .expect("decodes");
    let s = &rec.scores;
    println!(
        "means baseline {} control {} trained {} noise {}; nu {} delta_learn {}",
        s.means[0], s.means[1], s.means[2], s.means[3], s.nu, s.delta_learn
    );
    assert!(s.passed, "the learning criterion holds");
    // Each score is the scored account's net in the episode's results.xr,
    // and every evaluation episode meets n_act and n_fill.
    assert_eq!(s.episodes.len(), 40);
    for (entry, score) in &s.episodes {
        let a = episode_figures(&reg, entry).expect("figures");
        assert_eq!(round_score(a.net), *score);
        assert!(a.totals[2].orders.orders >= block.n_act);
        assert!(a.totals[2].fills >= block.n_fill);
    }
    // One evaluation episode replays under the X-M4 paced mode to its
    // recorded output hash (X-M5 plan 6 item 1; CORE 9 item 5), on a
    // scripted wall.
    let ep = run
        .episodes
        .iter()
        .find(|e| e.role == xynthex_tape::manifest::EvalRole::Trained)
        .expect("a trained episode");
    let (m, _) =
        Manifest::from_file(&fs::read(ep.dir.join(MANIFEST)).expect("manifest")).expect("decodes");
    let cfg = config_of(&m).expect("an R-M2 configuration");
    let (wall, _script) = ScriptedWall::new(0);
    let mut paced = Paced::new(wall, Speed::new(Decimal::ONE).expect("k"), START);
    let replayed =
        replay_dir_with_mode(&ep.dir, &cfg, &fingerprint_input(), &mut paced).expect("paced");
    let sealed = m.results.as_ref().expect("sealed").output_hash;
    assert_eq!(replayed.output_hash, sealed, "paced replay");
    // The scores recompute from the tapes.
    let all = reg
        .reproduce_as(&Selection::default(), &clean())
        .expect("reproduce");
    assert!(all.ok(), "{all:?}");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn the_episode_seed_domains_agree() {
    assert_eq!(
        xynthex_rl::environment::EPISODE,
        xynthex_registry::training::EPISODE_DOMAIN
    );
    for k in 0..4 {
        assert_eq!(
            xynthex_rl::episode_seed(5, k),
            xynthex_registry::training::episode_seed(5, k)
        );
    }
}

/// XM7-05: built from an unpacked `.crate` (core trees `crate-<version>`,
/// CORE 10.2 "Build outside git"). The episodes this test adds record the
/// real fingerprint, so `registry add` refuses them by design
/// (`PackagedRunningBuild`, checked by
/// `xynthex-registry/tests/packaged_build.rs`): the test runs in the git
/// workspace only and says so from a `.crate`.
fn packaged() -> bool {
    xynthex_scenarios::run_files::fingerprint_input()
        .source_trees
        .as_slice()
        .iter()
        .any(|(_, tree)| tree.starts_with("crate-"))
}
