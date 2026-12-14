//! XM6-08 (ADR 0016 section 15; `docs/design/registry.md` 4.1, 4.3, 4.4):
//! a lockstep episode whose manifest holds a refusals block enters the
//! registry. `add` accepts it; `verify` passes, and fails on one flipped
//! byte of that block; `reproduce` replays it, and the replay of the
//! stored entry recomputes every reward given, refusals included.

use market_maker_rs::rl::InvalidActionPolicy;
use rust_decimal::Decimal;
use std::fs;
use std::path::{Path, PathBuf};
use xynthex_registry::{Added, Registry, Resim, RunningBuild, Selection};
use xynthex_rl::replay::{recompute_for, replay};
use xynthex_rl::{Action, Env, EnvConfig, Profile, gate_profile};
use xynthex_scenarios::rm2::Rm2Config;
use xynthex_scenarios::run_files::{fingerprint_input, running_build};
use xynthex_tape::manifest::{EvalRole, Manifest};
use xynthex_tape::run::MANIFEST;
use xynthex_types::xenc::to_bytes;
use xynthex_types::{AccountId, AgentId};

const STEPS: u64 = 10;
const FIRST: AgentId = AgentId(2);
/// A quote on the hedge instrument: inside the space, refused by the spec.
const INVALID: [usize; 7] = [1, 1, 0, 0, 0, 0, 0];
/// The tightest symmetric quote on the quoted instrument.
const VALID: [usize; 7] = [1, 0, 0, 0, 0, 0, 0];
/// The commit the stubbed clean build claims.
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn scratch(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!(
            "xynthex-rl-refused-registry-{}",
            std::process::id()
        ))
        .join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("test dir");
    d
}

fn clean() -> RunningBuild {
    let fingerprint = fingerprint_input();
    let mut build = running_build(&fingerprint);
    build.git_commit = COMMIT.to_owned();
    build.dirty = false;
    RunningBuild { fingerprint, build }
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

/// One training episode with refusals at steps 0 and 3, written to
/// `run_dir`, its manifest marked as a clean build at [`COMMIT`].
fn episode(run_dir: &Path) -> (Env, PathBuf) {
    fs::create_dir_all(run_dir).expect("run dir");
    let mut base = Rm2Config::short(0);
    base.arbitrageur = false;
    let mut env = Env::new(EnvConfig {
        scenario: xynthex_rl::host::Scenario::Rm2(base),
        profile: penalised(),
        run_dir: Some(run_dir.to_path_buf()),
        role: EvalRole::Training,
        training_ref: Some([9; 32]),
        policy_hash: [7; 32],
        second_agent: false,
        rate_limit: None,
        direct_view: false,
    })
    .expect("env");
    env.reset(4).expect("reset");
    let mut j = 0u64;
    loop {
        let heads = if j == 0 || j == 3 { INVALID } else { VALID };
        let out = env
            .step(&[Action {
                agent: FIRST,
                heads: heads.to_vec(),
            }])
            .expect("step");
        j += 1;
        if out.end.is_some() {
            break;
        }
    }
    let (path, manifest) = env
        .last_episode()
        .expect("episode")
        .written
        .clone()
        .expect("written");
    assert_eq!(manifest.refusals.expect("taped").as_slice().len(), 2);
    let file = path.join(MANIFEST);
    let (mut m, _) = Manifest::from_file(&fs::read(&file).expect("read")).expect("decode");
    m.build.git_commit = COMMIT.to_owned();
    m.build.dirty = false;
    fs::write(&file, m.to_file().expect("encode").0).expect("write");
    (env, path)
}

/// The frame header of `manifest.xm` before the body: 4 bytes of length,
/// then 2 bytes of kind.
const BODY_AT: usize = 6;

/// The exact byte range of the refusals block in an encoded manifest file.
/// The body with the block is the body without it plus the block as a
/// suffix (the block is written last, ADR 0016 section 15), and the body
/// starts at [`BODY_AT`].
fn block_range(file: &[u8]) -> std::ops::Range<usize> {
    let (mut m, _) = Manifest::from_file(file).expect("decode");
    assert!(m.refusals.is_some(), "the manifest holds a refusals block");
    let with = to_bytes(&m).expect("encode with");
    m.refusals = None;
    let without = to_bytes(&m).expect("encode without");
    assert!(
        with.len() > without.len() && with.starts_with(&without),
        "the body with refusals is the body without them plus a suffix"
    );
    assert_eq!(
        &file[BODY_AT..BODY_AT + with.len()],
        with.as_slice(),
        "the body starts at offset {BODY_AT} of the file"
    );
    BODY_AT + without.len()..BODY_AT + with.len()
}

#[test]
fn an_episode_with_refusals_is_added_verified_and_reproduced() {
    if packaged() {
        eprintln!("skipped from a .crate: registry add refuses a packaged build");
        return;
    }
    let s = scratch("one");
    let (env, run_dir) = episode(&s.join("run"));
    let reg = Registry::new(s.join("reg"));
    reg.init().expect("init");
    let id = match reg.add_as(&run_dir, false, &clean()).expect("add") {
        Added::New { entry_id, .. } => entry_id,
        other => panic!("{other:?}"),
    };
    reg.verify(&[], false).expect("verify");

    // Each of the 8 bits of each byte of the refusals block, flipped,
    // fails the file hash check of verify against the entry record
    // (registry.md 4.3).
    let entry = reg.entry_dir(&id);
    let path = entry.join(MANIFEST);
    let original = fs::read(&path).expect("manifest");
    let range = block_range(&original);
    for at in range {
        for bit in 0..8 {
            let mut b = original.clone();
            b[at] ^= 1u8 << bit;
            fs::write(&path, &b).expect("write");
            let err = reg
                .verify(&[], false)
                .expect_err("a flipped bit of the refusals block fails verify");
            assert!(
                err.path.ends_with(MANIFEST)
                    && err.reason == "length or BLAKE3 differs from the record",
                "byte {at} bit {bit}: {err}"
            );
        }
    }
    fs::write(&path, &original).expect("restore");
    reg.verify(&[], false).expect("verify after restore");

    // `reproduce` replays the entry and recomputes its results; the
    // resim of a lockstep run is refused, not a failure.
    let report = reg
        .reproduce_as(&Selection::default(), &clean())
        .expect("reproduce");
    assert!(report.ok(), "{report:?}");
    assert_eq!(report.reproduced.len(), 1);
    assert!(matches!(report.reproduced[0].resim, Resim::Refused(_)));

    // The stored entry replays with its refusals, and every reward given
    // recomputes from it, refusals included.
    let (replayed, outputs) = replay(&entry).expect("the entry replays");
    assert_eq!(replayed.refusals.len(), 2);
    let penalty = env.profile().penalty();
    let given = &env.last_episode().expect("episode").given;
    assert!(given.iter().any(|g| g.reward.refusals > 0));
    for g in given {
        let (reward, _) = recompute_for(
            &outputs,
            g.agent,
            &[AccountId(FIRST.0)],
            g.from,
            g.to,
            penalty,
            &replayed.refusals,
        )
        .expect("recompute");
        assert_eq!(reward, g.reward, "{:?} at {:?}", g.agent, g.to);
        // Without the refusals the recomputation differs exactly on the
        // steps that charged one.
        let (bare, _) = recompute_for(
            &outputs,
            g.agent,
            &[AccountId(FIRST.0)],
            g.from,
            g.to,
            penalty,
            &[],
        )
        .expect("recompute without refusals");
        assert_eq!(
            bare != g.reward,
            g.reward.refusals > 0,
            "{:?} at {:?}",
            g.agent,
            g.to
        );
    }
    let _ = fs::remove_dir_all(&s);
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
