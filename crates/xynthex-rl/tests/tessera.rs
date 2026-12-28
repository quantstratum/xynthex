//! XM6-07 (ADR 0016 section 16): the environment as a tessera-rl 0.3 host
//! environment. Both ids are registered; refusals go through the joint
//! action validation hook and stay taped in the refusals block; a pool runs
//! several episodes, one run directory each, with the same tapes and
//! rewards as the same actions sent through `Env::step`; abort is reserved
//! for run faults; and a pool episode with refusals is added to a registry
//! and verifies.

use market_maker_rs::rl::{ACTION_HEAD_COUNT, InvalidActionPolicy};
use rust_decimal::Decimal;
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use tessera_rl_core::envs::{HostRegistration, registered_host};
use tessera_rl_core::{HostEnvironment, HostSeed, TurnStructure};
use tessera_rl_engine::{AutoReset, EngineError, HostPool, PoolOptions, Reseed};
use tessera_rl_num::identity::Seed;
use xynthex_registry::{Added, Registry, RunningBuild};
use xynthex_rl::host::Scenario;
use xynthex_rl::tessera::{
    ABORT_WRITE, LOCKSTEP1_ID, LOCKSTEP2_ID, LockstepConfig, LockstepHost, LockstepPool, PoolError,
    REFUSED, SeedRule, hold_heads,
};
use xynthex_rl::{Action, Env, EnvConfig, Profile, episode_seed, gate_profile};
use xynthex_scenarios::rm2::Rm2Config;
use xynthex_scenarios::run_files::{fingerprint_input, running_build};
use xynthex_tape::manifest::{EvalRole, Manifest};
use xynthex_tape::run::MANIFEST;
use xynthex_types::AgentId;

const STEPS: u64 = 10;
const SEED: u64 = 4;
const FIRST: AgentId = AgentId(2);
const SECOND: AgentId = AgentId(3);
/// A quote on the hedge instrument: inside the space, refused by the spec.
const INVALID: [usize; 7] = [1, 1, 0, 0, 0, 0, 0];
/// The tightest symmetric quote on the quoted instrument.
const VALID: [usize; 7] = [1, 0, 0, 0, 0, 0, 0];
/// The steps whose action is refused.
const REFUSED_AT: [u64; 2] = [0, 3];
/// The commit the stubbed clean build claims: `add` refuses a dirty build.
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const POLICY: [u8; 32] = [7; 32];

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("xynthex-rl-tessera")
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("test dir");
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

fn config(run_dir: &Path, second: bool) -> EnvConfig {
    let mut base = Rm2Config::short(0);
    base.arbitrageur = false;
    if second {
        base.noise_every = 0;
    }
    EnvConfig {
        scenario: Scenario::Rm2(base),
        profile: penalised(),
        run_dir: Some(run_dir.to_path_buf()),
        role: EvalRole::Training,
        // `add` requires a training block hash with a role other than `None`.
        training_ref: Some([9; 32]),
        policy_hash: POLICY,
        second_agent: second,
        rate_limit: None,
        direct_view: false,
    }
}

fn options(n: u32, auto_reset: AutoReset) -> PoolOptions {
    let mut o = PoolOptions::new(NonZeroU32::new(n).expect("n"), Seed::new(SEED));
    o.auto_reset = auto_reset;
    o
}

fn row(heads: &[usize; 7]) -> Vec<i32> {
    heads
        .iter()
        .map(|h| i32::try_from(*h).expect("i32"))
        .collect()
}

/// Instance 1's heads at step `j` in the pool tests: refused at 3, with
/// instance 0, and at 5, so a call rejected for instance 0 also queues
/// instance 1 (section 16.2: every instance, not only the lowest).
fn heads1(j: u64) -> [usize; 7] {
    if [3, 5].contains(&j) { INVALID } else { VALID }
}

/// Instance 0's heads at step `j`: refused at `REFUSED_AT`.
fn heads(j: u64) -> [usize; 7] {
    if REFUSED_AT.contains(&j) {
        INVALID
    } else {
        VALID
    }
}

fn manifest(dir: &Path) -> Manifest {
    Manifest::from_file(&fs::read(dir.join(MANIFEST)).expect("manifest"))
        .expect("decodes")
        .0
}

fn hashes(m: &Manifest) -> ([u8; 32], [u8; 32]) {
    let r = m.results.as_ref().expect("sealed");
    (r.input_hash, r.output_hash)
}

fn refusals(m: &Manifest) -> Vec<(u32, xynthex_types::SimTime)> {
    m.refusals
        .as_ref()
        .map(|r| r.as_slice().to_vec())
        .unwrap_or_default()
}

/// One episode of `heads(agent, j)` sent through `Env::step` from `seed`:
/// its rewards per step (slot order) and its run directory.
fn rust_episode(
    root: &Path,
    second: bool,
    seed: u64,
    heads: impl Fn(AgentId, u64) -> [usize; 7],
) -> (Vec<Vec<f32>>, PathBuf) {
    fs::create_dir_all(root).expect("rust dir");
    let mut env = Env::new(config(root, second)).expect("env");
    env.reset(seed).expect("reset");
    let mut rewards = Vec::new();
    for j in 0..STEPS {
        let actions: Vec<Action> = env
            .controlled()
            .into_iter()
            .map(|agent| Action {
                agent,
                heads: heads(agent, j).to_vec(),
            })
            .collect();
        let out = env.step(&actions).expect("step");
        rewards.push(out.agents.iter().map(|a| a.reward_f32).collect());
        assert_eq!(out.end.is_some(), j + 1 == STEPS, "step {j}");
    }
    let dir = env
        .last_episode()
        .and_then(|e| e.written.as_ref())
        .map(|(d, _)| d.clone())
        .expect("written");
    (rewards, dir)
}

#[test]
fn the_ids_are_registered_with_the_section_16_flags() {
    let mut ids: Vec<(&str, usize)> = registered_host()
        .expect("registry")
        .iter()
        .map(|r: &HostRegistration| (r.id(), r.max_agents()))
        .collect();
    ids.sort_unstable();
    // The options ids of XM6-10c and the execution id of ADR 0030 beside
    // the lockstep ids.
    assert_eq!(
        ids,
        vec![
            (xynthex_rl::tessera::EXECUTION1_ID, 1),
            (LOCKSTEP1_ID, 1),
            (LOCKSTEP2_ID, 2),
            (xynthex_rl::tessera::OPTIONS1_ID, 1),
            (xynthex_rl::tessera::OPTIONS2_ID, 2),
        ]
    );
    assert_eq!(<LockstepHost<1> as HostEnvironment>::ENV_ID, LOCKSTEP1_ID);
    assert_eq!(<LockstepHost<2> as HostEnvironment>::ENV_ID, LOCKSTEP2_ID);
    const {
        assert!(<LockstepHost<1> as HostEnvironment>::VALIDATES);
        assert!(!<LockstepHost<1> as HostEnvironment>::MASKS);
        assert!(!<LockstepHost<1> as HostEnvironment>::SPAWNS);
    }
    assert!(matches!(
        <LockstepHost<2> as HostEnvironment>::TURNS,
        TurnStructure::Mixed
    ));
    assert_eq!(REFUSED.code, 1);
}

#[test]
fn the_seed_rules_are_section_16_3() {
    let s = HostSeed::new(SEED, 3);
    assert_eq!(SeedRule::HostEpisodeSeed.run_seed(s), episode_seed(SEED, 3));
    assert_eq!(SeedRule::HostDirect.run_seed(s), SEED);
    assert_eq!(
        SeedRule::HostEpisodeSeed.id(),
        "xynthex-rl/2 host-episode-seed"
    );
    assert_eq!(SeedRule::HostDirect.id(), "xynthex-rl/2 host-direct");
}

#[test]
fn the_pool_refuses_what_section_16_refuses() {
    let root = dir("refuses");
    // Another agent count than `A`.
    let cfg = LockstepConfig::new(config(&root, true), SeedRule::HostEpisodeSeed);
    assert!(HostPool::<LockstepHost<1>, 1>::new(&cfg, options(1, AutoReset::NextStep)).is_err());
    // `SameStep` auto-reset.
    assert_eq!(
        LockstepPool::<1>::new(
            config(&root, false),
            SeedRule::HostEpisodeSeed,
            options(1, AutoReset::SameStep)
        )
        .err(),
        Some(PoolError::SameStep)
    );
    // An engine step limit (A1): only the profile's `max_steps` truncates.
    let mut limited = options(1, AutoReset::NextStep);
    limited.max_episode_steps = NonZeroU32::new(3);
    assert_eq!(
        LockstepPool::<1>::new(config(&root, false), SeedRule::HostEpisodeSeed, limited).err(),
        Some(PoolError::StepLimit)
    );
    // Section 9 test 5 through the host: `DirectView` is refused.
    let mut direct = config(&root, false);
    direct.direct_view = true;
    assert!(
        LockstepPool::<1>::new(
            direct,
            SeedRule::HostEpisodeSeed,
            options(1, AutoReset::NextStep)
        )
        .is_err()
    );
    // A reset or a step with no policy hash; a policy that does not name
    // each controlled agent once.
    let mut pool = LockstepPool::<1>::new(
        config(&root, false),
        SeedRule::HostEpisodeSeed,
        options(1, AutoReset::NextStep),
    )
    .expect("pool");
    assert_eq!(
        pool.reset_all(Reseed::Keep).err(),
        Some(PoolError::NoPolicy)
    );
    assert_eq!(pool.step(&row(&VALID)).err(), Some(PoolError::NoPolicy));
    assert_eq!(
        pool.set_policy(&[(FIRST, POLICY), (FIRST, POLICY)]).err(),
        Some(PoolError::Policy)
    );
    assert_eq!(
        pool.set_policy(&[(SECOND, POLICY)]).err(),
        Some(PoolError::Policy)
    );
    pool.set_policy(&[(FIRST, POLICY)]).expect("policy");
    pool.reset_all(Reseed::Keep).expect("reset");
    // Section 9 test 1 through the host: the pool's heads are the spec's.
    assert_eq!(pool.pool().action_heads(), (ACTION_HEAD_COUNT, 0));
    // Section 9 test 4 through the host: a head outside its range is the
    // engine's error, not a rejection by the hook, and steps nothing.
    let mut outside = row(&VALID);
    outside[0] = 99;
    match pool.step(&outside) {
        Err(PoolError::Engine(e)) => {
            assert!(!matches!(e, EngineError::ActionRejected { .. }), "{e:?}");
        }
        other => panic!("{other:?}"),
    }
    drop(pool);
    // A run root an earlier pool wrote to is refused (B4): its run counter
    // would start again at 0.
    assert!(root.join("0").join("0").join(MANIFEST).is_file());
    assert!(
        LockstepPool::<1>::new(
            config(&root, false),
            SeedRule::HostEpisodeSeed,
            options(1, AutoReset::NextStep)
        )
        .is_err()
    );
}

/// A bare `HostPool` shows the hook itself: a refused action rejects the
/// call and steps nothing (section 16.2); the resent call steps.
#[test]
fn the_validation_hook_rejects_a_refused_action() {
    let root = dir("hook");
    let cfg = LockstepConfig::new(config(&root, false), SeedRule::HostEpisodeSeed);
    let mut pool =
        HostPool::<LockstepHost<1>, 1>::new(&cfg, options(1, AutoReset::NextStep)).expect("pool");
    pool.reset_all(Reseed::Keep).expect("reset");
    fn input(d: &[i32]) -> tessera_rl_engine::ActionInput<'_> {
        tessera_rl_engine::ActionInput {
            discrete: d,
            continuous: &[],
        }
    }
    let invalid = row(&INVALID);
    match pool.step(input(&invalid)) {
        Err(EngineError::ActionRejected {
            instance,
            code,
            reason,
        }) => {
            assert_eq!((instance, code, reason), (0, REFUSED.code, REFUSED.reason));
        }
        other => panic!("{other:?}"),
    }
    let hold = row(&hold_heads(&penalised()).expect("hold"));
    pool.step(input(&hold)).expect("a valid action steps");
}

/// Two instances, three episodes each under `NextStep`: instance 0 refuses
/// at `REFUSED_AT`, instance 1 at 3 and 5. Each episode is one sealed run at
/// `<root>/<instance>/<run counter>/` with the tape, the refusals and the
/// rewards of the same actions sent through `Env::step` from the run seed
/// of rule `host-episode-seed`; the policy hash is the one set on the pool;
/// nothing aborts.
#[test]
fn a_pool_runs_several_episodes_one_run_directory_each() {
    const EPISODES: usize = 3;
    let root = dir("several");
    let runs = root.join("pool");
    let mut pool = LockstepPool::<1>::new(
        config(&runs, false),
        SeedRule::HostEpisodeSeed,
        options(2, AutoReset::NextStep),
    )
    .expect("pool");
    let policy = [5u8; 32];
    pool.set_policy(&[(FIRST, policy)]).expect("policy");
    pool.reset_all(Reseed::Keep).expect("reset");
    let mut pool_rewards = vec![vec![Vec::new(); EPISODES]; 2];
    for k in 0..EPISODES {
        if k > 0 {
            // The auto-reset step: its actions are ignored.
            pool.step(&[row(&VALID), row(&VALID)].concat())
                .expect("auto-reset");
        }
        for j in 0..STEPS {
            let actions = [row(&heads(j)), row(&heads1(j))].concat();
            let out = pool
                .step(&actions)
                .expect("a refused action is not an error");
            for (i, per_instance) in pool_rewards.iter_mut().enumerate() {
                per_instance[k].push(vec![out.rewards()[i]]);
                assert_eq!(out.episode_truncated()[i].get(), j + 1 == STEPS);
                assert!(!out.episode_terminated()[i].get());
                assert!(!out.aborted()[i].get(), "no abort");
            }
        }
    }
    assert_eq!(pool.pool().aborts(), 0);
    drop(pool);

    for (i, per_instance) in pool_rewards.iter().enumerate() {
        let mut names: Vec<String> = fs::read_dir(runs.join(i.to_string()))
            .expect("instance dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort_unstable();
        assert_eq!(names, vec!["0", "1", "2"], "one run directory per episode");
        for (k, pool_side) in per_instance.iter().enumerate() {
            let ours = runs.join(i.to_string()).join(k.to_string());
            let m = manifest(&ours);
            let (rewards, theirs) = rust_episode(
                &root.join(format!("rust-{i}-{k}")),
                false,
                episode_seed(
                    SEED + u64::try_from(i).expect("u64"),
                    u32::try_from(k).expect("u32"),
                ),
                |_, j| if i == 0 { heads(j) } else { heads1(j) },
            );
            assert_eq!(*pool_side, rewards, "{i} {k}");
            let rust = manifest(&theirs);
            assert_eq!(hashes(&m), hashes(&rust), "same tape {i} {k}");
            assert_eq!(refusals(&m), refusals(&rust));
            assert_eq!(refusals(&m).len(), 2, "refusals block {i} {k}");
            let group = m.lockstep.as_ref().expect("lockstep");
            assert_eq!(group.agents.as_slice(), &[(FIRST.0, policy)]);
        }
    }
}

/// Two controlled agents (section 9 test 7 through the host): the second
/// refuses at `REFUSED_AT` and the first at 3; each agent's pairs are taped, and the per agent
/// rewards and the tape equal `Env::step`'s.
#[test]
fn two_agents_refuse_per_agent() {
    let root = dir("pair");
    let runs = root.join("pool");
    let mut pool = LockstepPool::<2>::new(
        config(&runs, true),
        SeedRule::HostEpisodeSeed,
        options(1, AutoReset::Disabled),
    )
    .expect("pool");
    pool.set_policy(&[(FIRST, POLICY), (SECOND, POLICY)])
        .expect("policy");
    pool.reset_all(Reseed::Keep).expect("reset");
    let pick = |agent: AgentId, j: u64| {
        if agent == SECOND {
            heads(j)
        } else if j == 3 {
            INVALID
        } else {
            VALID
        }
    };
    let mut rewards = Vec::new();
    for j in 0..STEPS {
        let actions = [row(&pick(FIRST, j)), row(&pick(SECOND, j))].concat();
        let out = pool.step(&actions).expect("step");
        rewards.push(out.rewards().to_vec());
    }
    drop(pool);
    let (rust_rewards, theirs) =
        rust_episode(&root.join("rust"), true, episode_seed(SEED, 0), pick);
    assert_eq!(rewards, rust_rewards);
    let m = manifest(&runs.join("0").join("0"));
    assert_eq!(hashes(&m), hashes(&manifest(&theirs)));
    let taped = refusals(&m);
    assert_eq!(taped.len(), 3, "{taped:?}");
    assert_eq!(taped, refusals(&manifest(&theirs)));
}

/// Abort only for a run fault: run files that cannot be written abort the
/// episode with code 3; the steps before it, refusals included, do not.
#[test]
fn a_run_fault_aborts_with_its_code() {
    let root = dir("fault");
    // The run root is a file: the instance's run directory cannot be made.
    let file = root.join("not-a-dir");
    fs::write(&file, b"x").expect("file");
    let mut pool = LockstepPool::<1>::new(
        config(&file, false),
        SeedRule::HostEpisodeSeed,
        options(1, AutoReset::Disabled),
    )
    .expect("pool");
    pool.set_policy(&[(FIRST, POLICY)]).expect("policy");
    pool.reset_all(Reseed::Keep).expect("reset");
    for j in 0..STEPS {
        let out = pool.step(&row(&heads(j))).expect("step");
        let last = j + 1 == STEPS;
        assert_eq!(out.aborted()[0].get(), last, "step {j}");
        if last {
            assert_eq!(out.abort_code()[0], ABORT_WRITE);
        }
    }
    assert_eq!(pool.pool().aborts(), 1);
}

/// After an abort the instance is pending its reset; under `NextStep` the
/// next step resets it, with no abort (M3).
#[test]
fn an_aborted_instance_resets_on_the_next_step() {
    let root = dir("fault-next");
    let file = root.join("not-a-dir");
    fs::write(&file, b"x").expect("file");
    let mut pool = LockstepPool::<1>::new(
        config(&file, false),
        SeedRule::HostEpisodeSeed,
        options(1, AutoReset::NextStep),
    )
    .expect("pool");
    pool.set_policy(&[(FIRST, POLICY)]).expect("policy");
    pool.reset_all(Reseed::Keep).expect("reset");
    for j in 0..STEPS {
        let out = pool.step(&row(&VALID)).expect("step");
        if j + 1 == STEPS {
            assert!(out.aborted()[0].get());
            assert!(out.pending_reset()[0].get());
        }
    }
    let out = pool.step(&row(&VALID)).expect("the auto-reset step");
    assert!(!out.aborted()[0].get());
    assert_eq!(out.abort_code()[0], 0);
    assert_eq!(pool.pool().aborts(), 1);
}

/// A reset over a running episode seals it; a failed seal aborts the reset
/// with code 3 and leaves the instance pending (M3).
#[test]
fn a_reset_whose_seal_fails_aborts() {
    let root = dir("fault-reset");
    let file = root.join("not-a-dir");
    fs::write(&file, b"x").expect("file");
    let mut pool = LockstepPool::<1>::new(
        config(&file, false),
        SeedRule::HostEpisodeSeed,
        options(1, AutoReset::Disabled),
    )
    .expect("pool");
    pool.set_policy(&[(FIRST, POLICY)]).expect("policy");
    pool.reset_all(Reseed::Keep).expect("reset");
    pool.step(&row(&VALID)).expect("step");
    let out = pool.reset(&[0], Reseed::Keep).expect("reset 0");
    assert!(out.aborted()[0].get());
    assert_eq!(out.abort_code()[0], ABORT_WRITE);
    assert!(out.pending_reset()[0].get());
}

/// `Env::note_refusals` (M4): a queued pair of the open decision is taped
/// once when `Drop` seals the run; an agent outside the decision is
/// ignored, and with no open decision nothing happens.
#[test]
fn queued_refusals_are_taped_when_the_run_is_sealed() {
    let root = dir("note");
    let mut env = Env::new(config(&root, false)).expect("env");
    env.note_refusals(&[FIRST]);
    let reset = env.reset(SEED).expect("reset");
    env.note_refusals(&[FIRST, FIRST, AgentId(99)]);
    drop(env);
    let dirs: Vec<PathBuf> = fs::read_dir(&root)
        .expect("root")
        .map(|e| e.expect("entry").path())
        .collect();
    assert_eq!(dirs.len(), 1, "{dirs:?}");
    let m = manifest(&dirs[0]);
    assert_eq!(refusals(&m), vec![(FIRST.0, reset.t)]);
}

/// A pool episode with refusals is added to a registry and verifies.
#[test]
fn a_pool_episode_with_refusals_is_added_and_verifies() {
    if packaged() {
        eprintln!("skipped from a .crate: registry add refuses a packaged build");
        return;
    }
    let root = dir("registry");
    let runs = root.join("pool");
    let mut pool = LockstepPool::<1>::new(
        config(&runs, false),
        SeedRule::HostEpisodeSeed,
        options(1, AutoReset::Disabled),
    )
    .expect("pool");
    pool.set_policy(&[(FIRST, POLICY)]).expect("policy");
    pool.reset_all(Reseed::Keep).expect("reset");
    for j in 0..STEPS {
        pool.step(&row(&heads(j))).expect("step");
    }
    drop(pool);
    let ep = runs.join("0").join("0");
    let mut m = manifest(&ep);
    assert_eq!(refusals(&m).len(), REFUSED_AT.len());
    m.build.git_commit = COMMIT.to_owned();
    m.build.dirty = false;
    fs::write(ep.join(MANIFEST), m.to_file().expect("encodes").0).expect("write");
    let fingerprint = fingerprint_input();
    let mut build = running_build(&fingerprint);
    build.git_commit = COMMIT.to_owned();
    build.dirty = false;
    let running = RunningBuild { fingerprint, build };
    let reg = Registry::new(root.join("registry"));
    reg.init().expect("init");
    let added = reg.add_as(&ep, false, &running).expect("add");
    assert!(matches!(added, Added::New { .. }), "{added:?}");
    reg.verify(&[], false).expect("verifies");
}

/// The engine builds the instances in index order (section 16.5): the
/// instance a pool calls `i` writes under `<root>/<i>`.
#[test]
fn instance_indices_follow_the_pool_order() {
    let root = dir("order");
    let mut pool = LockstepPool::<1>::new(
        config(&root, false),
        SeedRule::HostDirect,
        options(3, AutoReset::Disabled),
    )
    .expect("pool");
    pool.set_policy(&[(FIRST, POLICY)]).expect("policy");
    let seeds = [Seed::new(11), Seed::new(22), Seed::new(33)];
    pool.reset_all(Reseed::List(&seeds)).expect("reset");
    // Instance 1 only: its first episode is abandoned at once by a reset.
    pool.reset(&[1], Reseed::List(&[Seed::new(44)]))
        .expect("reset 1");
    drop(pool);
    let m = manifest(&root.join("1").join("0"));
    assert_eq!(m.run.seed, 22, "host-direct: the declared seed");
    for i in 0..3 {
        assert!(root.join(i.to_string()).join("0").join(MANIFEST).is_file());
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
