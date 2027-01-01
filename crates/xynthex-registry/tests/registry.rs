//! `xynthex-registry` (`docs/design/registry.md` 10.1; XM5-09): `add`,
//! its refusals, `verify` against one flipped byte, and `reproduce` by
//! tier, the lockstep entry included; and 10.1b (XM5-09b): `add-training`
//! and its refusals, the training record under `verify` and `reproduce`,
//! `retire`, and the gate list.

use std::fs;
use std::path::{Path, PathBuf};
use xynthex_registry::record::{
    ENTRY_FORMAT_2, EntryRecord, Form, REGISTRY_FORMAT, blake3, entry_id, hex,
};
use xynthex_registry::{AddError, Added, Limits, Registry, Resim, RunningBuild, Selection};
use xynthex_scenarios::rm2::{Rm2Config, run};
use xynthex_scenarios::run_files::{fingerprint_input, running_build, write_run};
use xynthex_tape::manifest::{EndReason, EvalRole, Lockstep, Manifest, Tier};
use xynthex_tape::run::MANIFEST;
use xynthex_types::SimDuration;
use xynthex_types::xenc::SortedVec;

/// The commit the stubbed clean build claims.
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// A scratch directory unique to this process and test, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("reg-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn join(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `golden_rm2_tiny`.
fn tiny() -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg
}

/// A clean build at [`COMMIT`] with this binary's fingerprint.
fn clean() -> RunningBuild {
    let fingerprint = fp();
    let mut build = running_build(&fingerprint);
    build.git_commit = COMMIT.to_owned();
    build.dirty = false;
    RunningBuild { fingerprint, build }
}

/// This build's fingerprint, for the runs and the running build of these
/// tests. Built from an unpacked `.crate`, the declared tree markers
/// (`crate-<version>`, CORE 10.2 "Build outside git") are replaced by a
/// stub tree, as `clean` stubs the commit and the dirty flag: `add`
/// refuses a packaged build by design (`tests/packaged_build.rs` checks
/// that with the real values) and these tests are about everything else.
/// In the git workspace no tree is a marker and nothing changes.
fn fp() -> xynthex_tape::manifest::FingerprintInput {
    let mut f = fingerprint_input();
    let trees: Vec<(String, String)> = f
        .source_trees
        .as_slice()
        .iter()
        .map(|(name, tree)| {
            let tree = if tree.starts_with("crate-") {
                "0".repeat(40)
            } else {
                tree.clone()
            };
            (name.clone(), tree)
        })
        .collect();
    f.source_trees = SortedVec::new(trees).unwrap();
    f
}

fn read_manifest(dir: &Path) -> Manifest {
    Manifest::from_file(&fs::read(dir.join(MANIFEST)).unwrap())
        .unwrap()
        .0
}

fn rewrite(dir: &Path, alter: impl FnOnce(&mut Manifest)) {
    let mut m = read_manifest(dir);
    alter(&mut m);
    fs::write(dir.join(MANIFEST), m.to_file().unwrap().0).unwrap();
}

/// A tiny run directory at `dir`, with a clean build at [`COMMIT`].
fn run_dir(dir: &Path) -> PathBuf {
    let cfg = tiny();
    write_run(dir, &cfg, &run(&cfg), fp()).unwrap();
    rewrite(dir, |m| {
        m.build.git_commit = COMMIT.to_owned();
        m.build.dirty = false;
    });
    dir.to_path_buf()
}

/// Makes `dir` a lockstep evaluation run with `policy`: a real episode of
/// the R-M2 lockstep variant on the tiny configuration, seed 7 (config
/// schema 9 with its group; XM5-14), ended by the controller after three
/// silent decisions (`Truncated`), written with a clean build at
/// [`COMMIT`].
fn lockstep(dir: &Path, role: EvalRole, policy: u8) {
    lockstep_with(dir, role, [policy; 32], 7, [9; 32], 3, Act::Silent);
}

/// What the controlled agent does at a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    /// Nothing.
    Silent,
    /// A market buy and a market sell of one spot lot at the first
    /// decision only.
    Once,
    /// A market buy and a market sell of one spot lot at every decision.
    RoundTrips,
}

/// The lockstep variant of [`tiny`] every lockstep test run uses.
fn tiny_lockstep() -> xynthex_scenarios::lockstep::LockstepRm2 {
    use std::num::NonZeroU64;
    use xynthex_scenarios::rm2::ControlledConfig;
    let mut base = tiny();
    base.arbitrageur = false;
    base.controlled = Some(ControlledConfig {
        kind: "test-controller".to_owned(),
        crate_name: "xynthex-registry".to_owned(),
        version: "0.1.0".to_owned(),
        think: SimDuration(0),
        step: SimDuration::from_millis(1_000).unwrap(),
        second: false,
        rate_limit: None,
    });
    xynthex_scenarios::lockstep::LockstepRm2 {
        base,
        max_commands: NonZeroU64::new(4).unwrap(),
    }
}

/// As [`lockstep`], with the seed, the `training_ref` and the number of
/// silent decisions before the end.
fn lockstep_with(
    dir: &Path,
    role: EvalRole,
    policy: [u8; 32],
    seed: u64,
    training_ref: [u8; 32],
    decisions: usize,
    act: Act,
) {
    use xynthex_core::orders::{OrderKind, Side};
    use xynthex_driver::agent::AgentCommand;
    use xynthex_scenarios::lockstep::LockstepRm2Run;
    use xynthex_tape::manifest::LockstepEnd;
    use xynthex_types::Lots;

    let scenario = tiny_lockstep();
    let mut live = LockstepRm2Run::start(&scenario, seed).unwrap();
    for k in 0..decisions {
        match live.run_until_decision().unwrap() {
            xynthex_driver::lockstep::Step::Decision(d) => {
                let trade = match act {
                    Act::Silent => false,
                    Act::Once => k == 0,
                    Act::RoundTrips => true,
                };
                let commands = if trade {
                    [Side::Buy, Side::Sell]
                        .into_iter()
                        .map(|side| AgentCommand::New {
                            instrument: xynthex_scenarios::rm2::SPOT_ID,
                            side,
                            qty: Lots(1),
                            kind: OrderKind::Market,
                            cl_ord_id: None,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let actions = d
                    .agents
                    .iter()
                    .map(|(a, deliveries)| (*a, vec![(deliveries.len() - 1, commands.clone())]))
                    .collect();
                live.submit(&actions).unwrap();
            }
            xynthex_driver::lockstep::Step::Ended(_) => panic!("ended early"),
        }
    }
    let results = live.end(LockstepEnd::Truncated).unwrap();
    let _ = fs::remove_dir_all(dir);
    // A directory named `episode-*` is written as a benchmark episode, its
    // outputs hashed only (12.3).
    let write = if dir.to_string_lossy().contains("episode-") {
        xynthex_scenarios::run_files::write_lockstep_episode
    } else {
        xynthex_scenarios::run_files::write_lockstep_run_refused
    };
    write(
        dir,
        &scenario.config(seed),
        &live.tape().tape,
        live.sealed_core()
            .unwrap()
            .venue
            .exchange()
            .ledger()
            .journal(),
        Lockstep {
            max_commands: 4,
            role,
            training_ref: Some(training_ref),
            agents: SortedVec::new(vec![(2, policy)]).unwrap(),
        },
        results.lockstep.clone(),
        &[],
        results.run.end,
        fp(),
    )
    .unwrap();
    rewrite(dir, |m| {
        m.build.git_commit = COMMIT.to_owned();
        m.build.dirty = false;
    });
}

fn new_execution(dir: &Path) {
    fs::remove_dir_all(dir.join("diag")).unwrap();
    xynthex_scenarios::run_files::write_execution_line(dir);
}

fn registry(s: &Scratch) -> Registry {
    let r = Registry::new(s.join("registry"));
    r.init().unwrap();
    r
}

fn id_of(a: &Added) -> String {
    match a {
        Added::New { entry_id } | Added::Execution { entry_id } | Added::Unchanged { entry_id } => {
            entry_id.clone()
        }
    }
}

/// Every file under `dir`, relative, with its bytes.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push((
                    p.strip_prefix(dir).unwrap().to_path_buf(),
                    fs::read(&p).unwrap(),
                ));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn add_round_trip_and_executions() {
    let s = Scratch::new("round");
    let reg = registry(&s);
    let dir = run_dir(&s.join("run"));
    let added = reg.add_as(&dir, false, &clean()).unwrap();
    assert!(matches!(added, Added::New { .. }), "{added:?}");
    let id = id_of(&added);
    let v = reg.verify(&[], false).unwrap();
    assert_eq!(v.entries, 1);
    let record =
        EntryRecord::from_file(&fs::read(reg.entry_dir(&id).join("entry.xm")).unwrap()).unwrap();
    let recomputed = entry_id(
        &record.manifest_hash,
        &record.input_hash,
        &record.output_hash,
        &record.results_hash,
    )
    .unwrap();
    assert_eq!(hex(&recomputed), id);
    assert!(!reg.entry_dir(&id).join("diag").exists());

    // The same directory again: no write.
    let before = snapshot(reg.root());
    assert_eq!(
        reg.add_as(&dir, false, &clean()).unwrap(),
        Added::Unchanged {
            entry_id: id.clone()
        }
    );
    assert_eq!(snapshot(reg.root()), before);

    // A second execution: one entry, two ExecutionIds; only executions.txt
    // and index.txt change.
    new_execution(&dir);
    assert_eq!(
        reg.add_as(&dir, false, &clean()).unwrap(),
        Added::Execution {
            entry_id: id.clone()
        }
    );
    let after = snapshot(reg.root());
    let changed: Vec<_> = before
        .iter()
        .zip(&after)
        .filter(|(a, b)| a != b)
        .map(|(a, _)| a.0.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(changed, ["executions.txt", "index.txt"]);
    let execs = fs::read_to_string(reg.entry_dir(&id).join("executions.txt")).unwrap();
    assert_eq!(execs.lines().count(), 2);
    assert_eq!(
        fs::read_to_string(reg.root().join("index.txt"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    reg.verify(&[], false).unwrap();
}

/// Adds `dir` after `alter`, and checks the typed refusal and that
/// nothing was written.
fn refused(name: &str, alter: impl FnOnce(&Path, &mut RunningBuild)) -> AddError {
    refused_with(name, |r| r, alter)
}

fn refused_with(
    name: &str,
    limits: impl FnOnce(Registry) -> Registry,
    alter: impl FnOnce(&Path, &mut RunningBuild),
) -> AddError {
    let s = Scratch::new(name);
    let reg = limits(registry(&s));
    let dir = run_dir(&s.join("run"));
    let mut running = clean();
    alter(&dir, &mut running);
    let before = snapshot(reg.root());
    let e = reg.add_as(&dir, false, &running).unwrap_err();
    assert_eq!(
        snapshot(reg.root()),
        before,
        "{name}: something was written"
    );
    e
}

#[test]
fn add_refuses_a_dirty_build() {
    assert_eq!(
        refused("dirty-manifest", |d, _| rewrite(d, |m| m.build.dirty =
            true)),
        AddError::DirtyManifest
    );
    assert_eq!(
        refused("dirty-running", |_, r| r.build.dirty = true),
        AddError::DirtyRunningBuild
    );
    assert!(matches!(
        refused("other-commit", |_, r| r.build.git_commit = "f".repeat(40)),
        AddError::CommitMismatch { .. }
    ));
    assert_eq!(
        refused("unknown-commit", |d, r| {
            rewrite(d, |m| m.build.git_commit = "unknown".to_owned());
            r.build.git_commit = "unknown".to_owned();
        }),
        AddError::UnknownRunningCommit
    );
    assert_eq!(
        refused("packaged-build", |_, r| {
            let trees = r
                .fingerprint
                .source_trees
                .as_slice()
                .iter()
                .map(|(name, _)| (name.clone(), "crate-0.1.0".to_owned()))
                .collect();
            r.fingerprint.source_trees = SortedVec::new(trees).unwrap();
        }),
        AddError::PackagedRunningBuild
    );
}

#[test]
fn add_refuses_an_unsealed_run() {
    assert_eq!(
        refused("unsealed", |d, _| rewrite(d, |m| m.results = None)),
        AddError::Unsealed
    );
    assert!(matches!(
        refused("torn", |d, _| {
            let p = d.join("inputs.xt");
            let mut b = fs::read(&p).unwrap();
            b.truncate(b.len() - 3);
            fs::write(p, b).unwrap();
        }),
        AddError::TornStream {
            file: "inputs.xt",
            ..
        }
    ));
    assert!(matches!(
        refused("fatal", |d, _| rewrite(d, |m| {
            m.results.as_mut().unwrap().end = EndReason::Fatal {
                seq: xynthex_types::Seq(1),
            };
        })),
        AddError::BadEnd(_)
    ));
}

/// ADR 0033: its manifest does not say which actors ran.
#[test]
fn add_refuses_a_run_whose_actors_changed() {
    assert_eq!(
        refused("changed", |d, _| {
            let name = xynthex_scenarios::live_actors::CHANGES_FILE;
            fs::write(d.join(name), "{}").unwrap();
        }),
        AddError::ActorsChanged
    );
}

#[test]
fn add_refuses_format_identity_and_execution_faults() {
    assert!(matches!(
        refused("bad-manifest-hash", |d, _| {
            let p = d.join(MANIFEST);
            let mut b = fs::read(&p).unwrap();
            let n = b.len();
            b[n - 1] ^= 1;
            fs::write(p, b).unwrap();
        }),
        AddError::Format(_)
    ));
    assert!(matches!(
        refused("bad-crc", |d, _| {
            let p = d.join("index.xt");
            let mut b = fs::read(&p).unwrap();
            let n = b.len();
            b[n / 2] ^= 1;
            fs::write(p, b).unwrap();
        }),
        AddError::Format(_)
    ));
    assert_eq!(
        refused("no-diag", |d, _| fs::remove_dir_all(d.join("diag"))
            .unwrap()),
        AddError::NoDiag
    );
    assert_eq!(
        refused("no-exec", |d, _| fs::write(
            d.join("diag/driver.jsonl"),
            "{}\n"
        )
        .unwrap()),
        AddError::NoExecutionId
    );
    assert!(matches!(
        refused("text-run-id", |d, _| rewrite(d, |m| m.run.run_id =
            "rm2-7".to_owned())),
        AddError::TextRunId(_)
    ));
    assert!(matches!(
        refused("wrong-run-id", |d, _| rewrite(d, |m| {
            m.run.run_id = "00000000-0000-5000-8000-000000000000".to_owned();
        })),
        AddError::RunIdMismatch { .. }
    ));
    assert_eq!(
        refused("role-none", |d, _| lockstep(d, EvalRole::None, 1)),
        AddError::RoleNone
    );
    assert_eq!(
        refused("abandoned", |d, _| {
            lockstep(d, EvalRole::Control, 1);
            rewrite(d, |m| {
                m.results.as_mut().unwrap().lockstep =
                    Some(xynthex_tape::manifest::LockstepOutcome {
                        end: Some(xynthex_tape::manifest::LockstepEnd::Abandoned),
                        decisions: SortedVec::new(vec![(2, 0)]).unwrap(),
                    });
            });
        }),
        AddError::AbandonedEvaluation(EvalRole::Control)
    );
}

#[test]
fn add_refuses_a_non_conforming_replay() {
    assert!(matches!(
        refused("core-drift", |_, r| r.fingerprint.rustc =
            "0.0.0".to_owned()),
        AddError::NonConformingReplay(_)
    ));
    let e = refused("output-hash", |d, _| {
        rewrite(d, |m| {
            m.results.as_mut().unwrap().output_hash = [1; 32];
        })
    });
    // The tape reader binds the sealed output hash to the stored outputs
    // and the index, so it refuses this one as a damaged tape before the
    // comparison of CORE 10.3 step 4; either way it is refused.
    assert!(
        matches!(e, AddError::Format(_) | AddError::NonConformingReplay(_)),
        "{e:?}"
    );
    assert_eq!(
        refused("results", |d, _| fs::write(d.join("results.xr"), b"x")
            .unwrap()),
        AddError::ResultsMismatch
    );
}

#[test]
fn add_refuses_over_the_size_limits() {
    let lim = |file, entry, total| move |r: Registry| r.with_limits(Limits { file, entry, total });
    assert!(matches!(
        refused_with("file-limit", lim(1024, u64::MAX, u64::MAX), |_, _| {}),
        AddError::FileTooLarge { .. }
    ));
    assert!(matches!(
        refused_with("entry-limit", lim(u64::MAX, 1024, u64::MAX), |_, _| {}),
        AddError::EntryTooLarge { .. }
    ));
    assert!(matches!(
        refused_with("total-limit", lim(u64::MAX, u64::MAX, 1024), |_, _| {}),
        AddError::RegistryTooLarge { .. }
    ));
}

#[test]
fn roles_and_policies_give_distinct_entries_with_one_run_id() {
    let s = Scratch::new("roles");
    let reg = registry(&s);
    let a = run_dir(&s.join("a"));
    let b = run_dir(&s.join("b"));
    let c = run_dir(&s.join("c"));
    lockstep(&a, EvalRole::Control, 1);
    lockstep(&b, EvalRole::Trained, 1);
    lockstep(&c, EvalRole::Control, 2);
    let ids: Vec<String> = [&a, &b, &c]
        .iter()
        .map(|d| id_of(&reg.add_as(d, false, &clean()).unwrap()))
        .collect();
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[0], ids[2]);
    let runs: Vec<String> = [&a, &b, &c]
        .iter()
        .map(|d| read_manifest(d).run.run_id)
        .collect();
    assert!(runs.iter().all(|r| *r == runs[0]));
    reg.verify(&[], false).unwrap();
}

/// 10.1: one flipped byte in any file of the registry fails `verify`.
/// Every offset of the files up to 4 KiB; for larger ones, 64 offsets
/// from a fixed seed plus the first and the last.
#[test]
fn verify_detects_one_flipped_byte_in_any_file() {
    let s = Scratch::new("flip");
    let reg = registry(&s);
    let dir = run_dir(&s.join("run"));
    let id = id_of(&reg.add_as(&dir, false, &clean()).unwrap());
    // gate.txt stays empty: the scenario name of a gate line is checked
    // against DES-SCEN only with the gate entries (XM5-18), so its bytes
    // are not yet covered; its form is (`stored_entries_and_the_gate_list`).
    reg.verify(&[], false).unwrap();
    let files: Vec<PathBuf> = snapshot(reg.root()).into_iter().map(|(p, _)| p).collect();
    let mut covered = Vec::new();
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for rel in &files {
        let path = reg.root().join(rel);
        let original = fs::read(&path).unwrap();
        let n = original.len();
        let offsets: Vec<usize> = if n <= 4 * 1024 {
            (0..n).collect()
        } else {
            let mut v = vec![0, n - 1];
            for _ in 0..64 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                v.push(usize::try_from(state % n as u64).unwrap());
            }
            v
        };
        for at in offsets {
            // The low bit, or the high one on odd offsets.
            let bit = if at % 2 == 0 { 0x01u8 } else { 0x80 };
            let mut b = original.clone();
            b[at] ^= bit;
            fs::write(&path, &b).unwrap();
            assert!(
                reg.verify(&[], false).is_err(),
                "{} byte {at} bit {bit:#x} not detected",
                rel.display()
            );
        }
        // Truncated and one appended byte.
        if n > 0 {
            fs::write(&path, &original[..n - 1]).unwrap();
            assert!(
                reg.verify(&[], false).is_err(),
                "{} truncated",
                rel.display()
            );
        }
        let mut longer = original.clone();
        longer.push(0);
        fs::write(&path, &longer).unwrap();
        assert!(
            reg.verify(&[], false).is_err(),
            "{} appended",
            rel.display()
        );
        fs::write(&path, &original).unwrap();
        covered.push(rel.file_name().unwrap().to_string_lossy().into_owned());
    }
    reg.verify(&[], false).unwrap();
    covered.sort();
    for name in [
        "FORMAT",
        "entry.xm",
        "executions.txt",
        "index.txt",
        "index.xt",
        "inputs.xt",
        "manifest.json",
        "manifest.xm",
        "outputs.xt",
        "results.xr",
        "retired.txt",
    ] {
        assert!(
            covered.iter().any(|c| c == name),
            "{name} not covered: {covered:?}"
        );
    }
    // An extra file, a missing file, a renamed entry.
    let entry = reg.entry_dir(&id);
    fs::write(entry.join("extra"), b"").unwrap();
    assert!(reg.verify(&[], false).is_err());
    fs::remove_file(entry.join("extra")).unwrap();
    let idx = fs::read(entry.join("index.xt")).unwrap();
    fs::remove_file(entry.join("index.xt")).unwrap();
    assert!(reg.verify(&[], false).is_err());
    fs::write(entry.join("index.xt"), idx).unwrap();
    let renamed = reg.entry_dir(&"0".repeat(64));
    fs::rename(&entry, &renamed).unwrap();
    assert!(reg.verify(&[], false).is_err());
    fs::rename(&renamed, &entry).unwrap();
    reg.verify(&[], false).unwrap();
}

/// Rehashes an entry after its files were altered: the record, the id,
/// the directory name and the index, so that `verify` passes.
fn reseal(reg: &Registry, id: &str) -> String {
    let dir = reg.entry_dir(id);
    let mut record = EntryRecord::from_file(&fs::read(dir.join("entry.xm")).unwrap()).unwrap();
    let (m, mh) = Manifest::from_file(&fs::read(dir.join(MANIFEST)).unwrap()).unwrap();
    let r = m.results.as_ref().unwrap();
    record.manifest_hash = mh;
    record.input_hash = r.input_hash;
    record.output_hash = r.output_hash;
    record.results_hash = blake3(&fs::read(dir.join("results.xr")).unwrap());
    record.entry_id = entry_id(&mh, &r.input_hash, &r.output_hash, &record.results_hash).unwrap();
    let files = record
        .files
        .as_slice()
        .iter()
        .filter(|(n, _, _)| dir.join(n).exists())
        .map(|(n, _, _)| {
            let b = fs::read(dir.join(n)).unwrap();
            (n.clone(), b.len() as u64, blake3(&b))
        })
        .collect();
    record.files = SortedVec::new(files).unwrap();
    fs::write(dir.join("entry.xm"), record.to_file().unwrap()).unwrap();
    fs::write(dir.join("manifest.json"), m.to_json()).unwrap();
    let new = hex(&record.entry_id);
    fs::rename(&dir, reg.entry_dir(&new)).unwrap();
    reg.rewrite_index().unwrap();
    new
}

#[test]
fn reproduce_by_tier() {
    let s = Scratch::new("reproduce");
    let reg = registry(&s);
    let cross = run_dir(&s.join("cross"));
    let same = run_dir(&s.join("same"));
    rewrite(&same, |m| {
        m.run.tier = Tier::SamePlatform;
        m.build.target_triple = "riscv64-none".to_owned();
    });
    let lock = run_dir(&s.join("lock"));
    lockstep(&lock, EvalRole::Baseline, 3);
    let ids: Vec<String> = [&cross, &same, &lock]
        .iter()
        .map(|d| id_of(&reg.add_as(d, false, &clean()).unwrap()))
        .collect();
    let report = reg.reproduce_as(&Selection::default(), &clean()).unwrap();
    assert!(report.ok(), "{report:?}");
    let resim_of = |id: &str| {
        report
            .reproduced
            .iter()
            .find(|r| r.entry_id == id)
            .map(|r| r.resim.clone())
            .unwrap()
    };
    assert_eq!(resim_of(&ids[0]), Resim::Reproduced);
    assert!(matches!(resim_of(&ids[1]), Resim::NotAllowed(_)));
    // The lockstep entry (XM5-08) is replayed and its resim refused.
    match resim_of(&ids[2]) {
        Resim::Refused(why) => assert!(why.contains("lockstep"), "{why}"),
        other => panic!("{other:?}"),
    }

    // Another running commit: nothing runs, and the report is not ok.
    let mut other = clean();
    other.build.git_commit = "e".repeat(40);
    let report = reg.reproduce_as(&Selection::default(), &other).unwrap();
    assert!(report.reproduced.is_empty() && report.other_commit.len() == 3);
    assert!(!report.ok());
    // Under --commit, the entries of that commit run.
    let sel = Selection {
        commit: Some(COMMIT.to_owned()),
        ..Selection::default()
    };
    assert_eq!(reg.reproduce_as(&sel, &other).unwrap().reproduced.len(), 3);
}

#[test]
fn verify_passes_and_reproduce_fails_on_rehashed_entries() {
    let s = Scratch::new("rehash");
    let reg = registry(&s);
    let dir = run_dir(&s.join("run"));
    let id = id_of(&reg.add_as(&dir, false, &clean()).unwrap());
    // results.xr altered, every hash rewritten.
    let p = reg.entry_dir(&id).join("results.xr");
    let mut b = fs::read(&p).unwrap();
    let n = b.len();
    b[n - 1] ^= 1;
    fs::write(&p, b).unwrap();
    let id2 = reseal(&reg, &id);
    reg.verify(&[], false).unwrap();
    let report = reg.reproduce_as(&Selection::default(), &clean()).unwrap();
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert!(report.failed[0].1.starts_with("results"), "{report:?}");
    // A wrong output_hash, every hash rewritten.
    let entry = reg.entry_dir(&id2);
    // An entry without outputs.xt: only the replay sees output_hash.
    fs::remove_file(entry.join("outputs.xt")).unwrap();
    rewrite(&entry, |m| {
        let r = m.results.as_mut().unwrap();
        r.outputs_persisted = false;
        r.output_bytes = 0;
        r.output_hash = [2; 32];
    });
    let _ = reseal(&reg, &id2);
    reg.verify(&[], false).unwrap();
    let report = reg.reproduce_as(&Selection::default(), &clean()).unwrap();
    assert!(report.failed[0].1.starts_with("replay"), "{report:?}");
}

#[test]
fn stored_entries_and_the_gate_list() {
    let s = Scratch::new("store");
    let store = s.join("store");
    let small = Limits {
        file: 1024,
        entry: 1024,
        total: u64::MAX,
    };
    let reg = registry(&s).with_store(&store).with_limits(small);
    let dir = run_dir(&s.join("run"));
    assert!(matches!(
        reg.add_as(&dir, false, &clean()).unwrap_err(),
        AddError::FileTooLarge { .. }
    ));
    let id = id_of(&reg.add_as(&dir, true, &clean()).unwrap());
    let v = reg.verify(&[], false).unwrap();
    assert_eq!((v.entries, v.stored), (0, 1));
    let without = Registry::new(reg.root());
    assert_eq!(without.verify(&[], false).unwrap().stored, 0);
    // A flipped byte in a stored file fails with the store.
    let p = store.join("entries").join(&id).join("inputs.xt");
    let orig = fs::read(&p).unwrap();
    let mut b = orig.clone();
    b[0] ^= 1;
    fs::write(&p, b).unwrap();
    assert!(reg.verify(&[], false).is_err());
    fs::write(&p, orig).unwrap();
    // A gate list naming a stored entry fails --gate.
    let gate = reg.root().join("gate.txt");
    fs::write(&gate, format!("scenario rm2-tiny {id}\n")).unwrap();
    assert!(reg.verify(&[], true).is_err());
    assert!(reg.verify(&[], false).is_ok());

    // An empty list, a duplicated name and an External scenario entry.
    let s2 = Scratch::new("gate");
    let reg = registry(&s2);
    let a = run_dir(&s2.join("a"));
    let ida = id_of(&reg.add_as(&a, false, &clean()).unwrap());
    assert!(reg.verify(&[], true).is_err());
    let gate = reg.root().join("gate.txt");
    fs::write(&gate, format!("scenario a {ida}\nscenario a {ida}\n")).unwrap();
    assert!(reg.verify(&[], true).is_err());
    // Unique names, but no library scenario and no training line (XM5-09b).
    fs::write(&gate, format!("scenario a {ida}\nscenario b {ida}\n")).unwrap();
    assert!(reg.verify(&[], true).is_err());
    let l = run_dir(&s2.join("l"));
    lockstep(&l, EvalRole::Baseline, 1);
    let idl = id_of(&reg.add_as(&l, false, &clean()).unwrap());
    let mut lines = [format!("scenario a {ida}"), format!("scenario l {idl}")];
    lines.sort();
    fs::write(&gate, format!("{}\n", lines.join("\n"))).unwrap();
    assert!(reg.verify(&[], true).is_err());
}

#[test]
fn add_refuses_formats_aborts_and_a_failed_stage() {
    assert!(matches!(
        refused("tape-format", |d, _| rewrite(d, |m| m.format.tape_format =
            99)),
        AddError::Format(_)
    ));
    assert!(matches!(
        refused("xenc", |d, _| rewrite(d, |m| m.format.xenc = 99)),
        AddError::Format(_)
    ));
    assert!(matches!(
        refused("aborted", |d, _| rewrite(d, |m| {
            m.results.as_mut().unwrap().end = EndReason::Aborted {
                cause: xynthex_tape::manifest::AbortCause::HubGone,
            };
        })),
        AddError::BadEnd(_)
    ));
    // A fault injected before the rename: the staged verify refuses and
    // nothing is left behind.
    assert!(matches!(
        refused_with("staged", Registry::with_fault_before_rename, |_, _| {}),
        AddError::StagedVerify(_)
    ));
}

#[test]
fn one_entry_lives_in_one_place() {
    let s = Scratch::new("place");
    let reg = registry(&s).with_store(s.join("store"));
    let dir = run_dir(&s.join("run"));
    reg.add_as(&dir, true, &clean()).unwrap();
    assert!(matches!(
        reg.add_as(&dir, false, &clean()).unwrap_err(),
        AddError::OtherPlace(_)
    ));
}

#[test]
fn ids_name_exactly_one_entry() {
    let s = Scratch::new("ids");
    let reg = registry(&s);
    let dir = run_dir(&s.join("run"));
    let id = id_of(&reg.add_as(&dir, false, &clean()).unwrap());
    assert_eq!(
        reg.verify(&[id[..16].to_owned()], false).unwrap().entries,
        1
    );
    assert_eq!(
        reg.verify(std::slice::from_ref(&id), false)
            .unwrap()
            .entries,
        1
    );
    for bad in [id[..10].to_owned(), "0".repeat(64), id.to_uppercase()] {
        assert!(
            reg.verify(std::slice::from_ref(&bad), false).is_err(),
            "{bad}"
        );
        let sel = Selection {
            ids: vec![bad],
            ..Selection::default()
        };
        assert!(reg.reproduce_as(&sel, &clean()).is_err());
    }
}

#[test]
fn reproduce_refuses_a_dirty_build_and_an_empty_commit() {
    let s = Scratch::new("dirty-repro");
    let reg = registry(&s);
    let dir = run_dir(&s.join("run"));
    reg.add_as(&dir, false, &clean()).unwrap();
    let mut dirty = clean();
    dirty.build.dirty = true;
    assert!(reg.reproduce_as(&Selection::default(), &dirty).is_err());
    let sel = Selection {
        commit: Some("a".repeat(40)),
        ..Selection::default()
    };
    let report = reg.reproduce_as(&sel, &clean()).unwrap();
    assert!(report.empty_selection && !report.ok());
}

#[test]
fn verify_applies_the_limits_and_follows_no_link() {
    let s = Scratch::new("limits");
    let reg = registry(&s);
    let dir = run_dir(&s.join("run"));
    let id = id_of(&reg.add_as(&dir, false, &clean()).unwrap());
    let small = |file, entry| {
        Registry::new(reg.root()).with_limits(Limits {
            file,
            entry,
            total: u64::MAX,
        })
    };
    assert!(small(1024, u64::MAX).verify(&[], false).is_err());
    assert!(small(u64::MAX, 1024).verify(&[], false).is_err());
    let entry = reg.entry_dir(&id);
    let target = s.join("elsewhere");
    fs::copy(entry.join("index.xt"), &target).unwrap();
    fs::remove_file(entry.join("index.xt")).unwrap();
    std::os::unix::fs::symlink(&target, entry.join("index.xt")).unwrap();
    assert!(reg.verify(&[], false).is_err());
}

#[test]
fn repair_recovers_an_interrupted_add() {
    let s = Scratch::new("repair");
    let reg = registry(&s);
    let dir = run_dir(&s.join("run"));
    reg.add_as(&dir, false, &clean()).unwrap();
    // A crash after the rename, before the index; a stale staging area.
    fs::write(reg.root().join("index.txt"), b"").unwrap();
    fs::create_dir_all(reg.root().join(".staging/x")).unwrap();
    assert!(reg.verify(&[], false).is_err());
    assert!(matches!(
        reg.add_as(&dir, false, &clean()).unwrap_err(),
        AddError::Registry(_)
    ));
    assert_eq!(reg.repair().unwrap().entries, 1);
    // A leftover temporary index is tolerated by add.
    fs::write(reg.root().join("index.txt.tmp"), b"x").unwrap();
    assert!(matches!(
        reg.add_as(&dir, false, &clean()).unwrap(),
        Added::Unchanged { .. }
    ));
}

#[test]
fn the_store_index_and_blobs_are_verified() {
    let s = Scratch::new("store-index");
    let store = s.join("store");
    let reg = registry(&s).with_store(&store);
    let dir = run_dir(&s.join("run"));
    let id = id_of(&reg.add_as(&dir, true, &clean()).unwrap());
    reg.verify(&[], false).unwrap();
    let ex = store.join("entries").join(&id).join("executions.txt");
    let orig = fs::read(&ex).unwrap();
    let mut b = orig.clone();
    b[0] = if b[0] == b'0' { b'1' } else { b'0' };
    fs::write(&ex, b).unwrap();
    assert!(reg.verify(&[], false).is_err());
    fs::write(&ex, orig).unwrap();
    for stray in ["loose", ".staging"] {
        fs::write(store.join(stray), b"").unwrap();
        assert!(reg.verify(&[], false).is_err(), "{stray}");
        fs::remove_file(store.join(stray)).unwrap();
    }
    let extra = blake3(b"extra");
    let h = hex(&extra);
    fs::create_dir_all(store.join("blake3").join(&h[..2])).unwrap();
    fs::write(store.join("blake3").join(&h[..2]).join(&h), b"extra").unwrap();
    assert!(reg.verify(&[], false).is_err());
    fs::remove_file(store.join("blake3").join(&h[..2]).join(&h)).unwrap();
    reg.verify(&[], false).unwrap();
}

#[test]
fn repair_prunes_blobs_of_a_cut_stored_add() {
    let s = Scratch::new("prune");
    let store = s.join("store");
    // The first stored add into an empty store directory.
    fs::create_dir_all(&store).unwrap();
    let reg = registry(&s).with_store(&store);
    reg.verify(&[], false).unwrap();
    let dir = run_dir(&s.join("run"));
    let id = id_of(&reg.add_as(&dir, true, &clean()).unwrap());
    // A cut between the blobs and the rename: the blobs stay, the entry
    // and its index line do not; and a temporary blob.
    fs::remove_dir_all(store.join("entries").join(&id)).unwrap();
    fs::write(store.join("index.txt"), b"").unwrap();
    let h = hex(&blake3(b"t"));
    fs::create_dir_all(store.join("blake3").join(&h[..2])).unwrap();
    fs::write(
        store.join("blake3").join(&h[..2]).join(format!("{h}.tmp")),
        b"t",
    )
    .unwrap();
    assert!(reg.verify(&[], false).is_err());
    assert_eq!(reg.repair().unwrap().stored, 0);
    assert!(fs::read_dir(store.join("blake3")).unwrap().next().is_none());
}

#[test]
fn an_id_in_both_places_fails_verify() {
    let s = Scratch::new("both");
    let store = s.join("store");
    let reg = registry(&s).with_store(&store);
    let dir = run_dir(&s.join("run"));
    let id = id_of(&reg.add_as(&dir, false, &clean()).unwrap());
    reg.verify(&[], false).unwrap();
    // Another registry adds the same run to the shared store.
    let other = Registry::new(s.join("other")).with_store(&store);
    other.init().unwrap();
    other.add_as(&dir, true, &clean()).unwrap();
    assert!(store.join("entries").join(&id).exists());
    assert!(reg.verify(&[], false).is_err());
}

// ------------------------------------------------------------ XM5-09b

use std::collections::BTreeMap;
use std::sync::OnceLock;
use xynthex_registry::training::{
    Direction, Episode, TRAINING, TRAINING_INPUT, TrainingBlock, TrainingInput, TrainingRecord,
    episode_seed,
};
use xynthex_registry::{RetireError, TrainingError};
use xynthex_types::Decimal;

/// The policy hashes of the fixture.
const BEFORE: [u8; 32] = [1; 32];
const AFTER: [u8; 32] = [2; 32];
const BASELINE: [u8; 32] = [3; 32];

/// The registry with the episodes of the training runs (`|E| = 10`, the
/// least `n_eval`), a plain R-M2 tiny entry and an evaluation entry in the
/// content store; built once, copied per test. The score is the
/// controlled agent's account `net` (ARB, account 2).
struct Fixture {
    base: PathBuf,
    /// The control trades at every decision, the trained policy once: the
    /// trained policy loses less, and the criterion holds.
    pass: TrainingInput,
    /// The trained policy trades as the control: the criterion fails.
    fail: TrainingInput,
    /// Every policy silent: every score 0, `nu = 0`: a negative result.
    flat: TrainingInput,
    /// `flat` with `n_act = 1`: the absent account still fails the floor.
    flat_floor: TrainingInput,
    /// `n_act` and `n_fill` over what the training episode did; only its
    /// training episode exists, which the check reads first.
    n_act: TrainingInput,
    n_fill: TrainingInput,
    /// `pass` with a second training episode: a record sharing its
    /// entries.
    pass2: TrainingInput,
    /// A block scoring account 1, not the controlled agent's (2).
    account: TrainingInput,
    plain: String,
    stored_control: (u64, [u8; 32]),
}

/// A block of the tiny lockstep scenario; `name` tells the sets apart
/// (as the trainer version).
fn block(name: &str) -> TrainingBlock {
    let lockstep = tiny_lockstep();
    let scenario_hash =
        xynthex_scenarios::run_files::lockstep_scenario_hash(&lockstep.config(0), 4, fp()).unwrap();
    TrainingBlock {
        scenario_hash,
        training_seed: 5,
        seed_rule: xynthex_registry::training::SEED_RULE.to_owned(),
        eval_seeds: (101..=110).collect(),
        noise_seeds: (201..=210).collect(),
        baseline: "once".to_owned(),
        baseline_hash: BASELINE,
        score: "account.net".to_owned(),
        account: 2,
        direction: Direction::Higher,
        m_learn: Decimal::from(2),
        n_train: 1,
        n_act: 1,
        n_fill: 1,
        n_eval: 10,
        target: "arbitrageur".to_owned(),
        profile: "gate".to_owned(),
        spec_id: "m4-01".to_owned(),
        trainer: "test".to_owned(),
        trainer_version: name.to_owned(),
        trainer_params: vec![],
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        if p.is_dir() {
            copy_tree(&p, &to.join(e.file_name()));
        } else {
            fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

fn id_bytes(id: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&id[2 * i..2 * i + 2], 16).unwrap();
    }
    out
}

/// One run of a set: its role, seed, policy hash and behaviour.
type Plan = (EvalRole, u64, [u8; 32], Act);

/// The runs of a training set under `b`: the training episode, then the
/// evaluations; `eval` gives each evaluation role's behaviour.
fn plans(b: &TrainingBlock, train: Act, eval: &dyn Fn(EvalRole) -> Act) -> Vec<Plan> {
    let mut out = vec![(
        EvalRole::Training,
        episode_seed(b.training_seed, 0),
        BEFORE,
        train,
    )];
    for seed in b.eval_seeds.clone() {
        for (role, policy) in [
            (EvalRole::Baseline, BASELINE),
            (EvalRole::Control, BEFORE),
            (EvalRole::Trained, AFTER),
        ] {
            out.push((role, seed, policy, eval(role)));
        }
    }
    for seed in b.noise_seeds.clone() {
        out.push((
            EvalRole::NoiseFloor,
            seed,
            BEFORE,
            eval(EvalRole::NoiseFloor),
        ));
    }
    out
}

/// Writes the runs of `plans` under `b` (in parallel) and adds them.
fn add_set(reg: &Registry, base: &Path, b: &TrainingBlock, plans: &[Plan]) -> Vec<Episode> {
    let tref = b.training_ref().unwrap();
    let dirs: Vec<PathBuf> = plans
        .iter()
        .map(|(role, seed, _, _)| base.join(format!("runs/{}-{role:?}-{seed}", b.trainer_version)))
        .collect();
    let jobs: Vec<_> = plans.iter().zip(&dirs).collect();
    std::thread::scope(|sc| {
        for chunk in jobs.chunks(8) {
            let handles: Vec<_> = chunk
                .iter()
                .map(|((role, seed, policy, act), d)| {
                    sc.spawn(move || lockstep_with(d, *role, *policy, *seed, tref, 10, *act))
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }
        }
    });
    plans
        .iter()
        .zip(&dirs)
        .map(|((role, seed, _, _), d)| Episode {
            role: *role,
            seed: *seed,
            entry_id: id_bytes(&id_of(&reg.add_as(d, false, &clean()).unwrap())),
        })
        .collect()
}

fn input(block: TrainingBlock, episodes: Vec<Episode>) -> TrainingInput {
    TrainingInput {
        block,
        policy_before: BEFORE,
        policy_after: AFTER,
        episodes,
    }
}

fn fixture() -> &'static Fixture {
    static F: OnceLock<Fixture> = OnceLock::new();
    F.get_or_init(|| {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("reg-09b-fixture-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let reg = Registry::new(base.join("registry")).with_store(base.join("store"));
        reg.init().unwrap();
        fs::create_dir_all(base.join("runs")).unwrap();
        let plain = id_of(
            &reg.add_as(&run_dir(&base.join("runs/plain")), false, &clean())
                .unwrap(),
        );
        let b = block("pass");
        let eval = |r: EvalRole| match r {
            EvalRole::Control | EvalRole::NoiseFloor => Act::RoundTrips,
            _ => Act::Once,
        };
        let pass = input(
            b.clone(),
            add_set(&reg, &base, &b, &plans(&b, Act::Once, &eval)),
        );
        let second = (
            EvalRole::Training,
            episode_seed(b.training_seed, 1),
            BEFORE,
            Act::Once,
        );
        let mut pass2 = pass.clone();
        pass2.episodes.extend(add_set(&reg, &base, &b, &[second]));
        let b = block("fail");
        let eval = |r: EvalRole| match r {
            EvalRole::Baseline => Act::Once,
            _ => Act::RoundTrips,
        };
        let fail = input(
            b.clone(),
            add_set(&reg, &base, &b, &plans(&b, Act::Once, &eval)),
        );
        let mut b = block("flat");
        b.n_act = 0;
        b.n_fill = 0;
        let flat = input(
            b.clone(),
            add_set(&reg, &base, &b, &plans(&b, Act::Silent, &|_| Act::Silent)),
        );
        let mut b = block("flat-floor");
        b.n_act = 1;
        b.n_fill = 0;
        let flat_floor = input(
            b.clone(),
            add_set(&reg, &base, &b, &plans(&b, Act::Silent, &|_| Act::Silent)),
        );
        // Only the training episode is real; the others are never read.
        let evidence = |name: &str, alter: &dyn Fn(&mut TrainingBlock)| {
            let mut b = block(name);
            alter(&mut b);
            let all = plans(&b, Act::Once, &|_| Act::Once);
            let mut eps = add_set(&reg, &base, &b, &all[..1]);
            eps.extend(all[1..].iter().map(|(role, seed, _, _)| Episode {
                role: *role,
                seed: *seed,
                entry_id: [0xee; 32],
            }));
            input(b, eps)
        };
        let n_act = evidence("n-act", &|b| b.n_act = 1_000);
        let n_fill = evidence("n-fill", &|b| b.n_fill = 1_000);
        let account = evidence("account", &|b| b.account = 1);
        // An evaluation entry of the pass set, in the content store.
        let b = block("pass");
        let seed = b.eval_seeds[0];
        let d = base.join("runs/stored-control");
        lockstep_with(
            &d,
            EvalRole::Control,
            BEFORE,
            seed,
            b.training_ref().unwrap(),
            11,
            Act::RoundTrips,
        );
        let stored = id_bytes(&id_of(&reg.add_as(&d, true, &clean()).unwrap()));
        Fixture {
            base,
            pass,
            fail,
            flat,
            flat_floor,
            n_act,
            n_fill,
            pass2,
            account,
            plain,
            stored_control: (seed, stored),
        }
    })
}

/// A copy of the fixture: its registry (with the store) and a directory
/// holding the trainer's output `input`.
fn copy(s: &Scratch, input: &TrainingInput) -> (Registry, PathBuf) {
    let f = fixture();
    copy_tree(&f.base.join("registry"), &s.join("registry"));
    copy_tree(&f.base.join("store"), &s.join("store"));
    let dir = s.join("trainer");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(TRAINING_INPUT), input.to_file().unwrap()).unwrap();
    let reg = Registry::new(s.join("registry")).with_store(s.join("store"));
    (reg, dir)
}

fn refusal(name: &str, alter: impl FnOnce(&mut TrainingInput)) -> TrainingError {
    let s = Scratch::new(name);
    let mut input = fixture().pass.clone();
    alter(&mut input);
    let (reg, dir) = copy(&s, &input);
    let before = snapshot(reg.root());
    let e = reg.add_training(&dir).unwrap_err();
    assert_eq!(snapshot(reg.root()), before, "{name}: nothing written");
    e
}

#[test]
fn add_training_writes_a_record_that_verifies() {
    let s = Scratch::new("training-ok");
    let (reg, dir) = copy(&s, &fixture().pass);
    let id = reg.add_training(&dir).unwrap();
    reg.verify(&[], false).unwrap();
    // Idempotent.
    assert_eq!(reg.add_training(&dir).unwrap(), id);
    let tdir = reg.training_dir(&id);
    let (rec, tid) = TrainingRecord::from_file(&fs::read(tdir.join(TRAINING)).unwrap()).unwrap();
    assert_eq!(hex(&tid), id);
    assert_eq!(rec.scores.episodes.len(), 40);
    assert!(rec.scores.nu > Decimal::ZERO);
    // The trained policy loses less than the control: it learned.
    assert!(rec.scores.passed, "{:?}", rec.scores);
    // The fail set records a verdict that does not hold.
    let s2 = Scratch::new("training-fail");
    let (reg2, dir2) = copy(&s2, &fixture().fail);
    let id2 = reg2.add_training(&dir2).unwrap();
    let (rec2, _) =
        TrainingRecord::from_file(&fs::read(reg2.training_dir(&id2).join(TRAINING)).unwrap())
            .unwrap();
    assert!(!rec2.scores.passed, "{:?}", rec2.scores);
    // A flipped byte of training.xm, at offsets from a fixed seed, fails.
    let p = tdir.join(TRAINING);
    let orig = fs::read(&p).unwrap();
    let mut x = 0x9e37_79b9_u64;
    for _ in 0..48 {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let at = usize::try_from(x >> 33).unwrap() % orig.len();
        let mut b = orig.clone();
        b[at] ^= 1;
        fs::write(&p, &b).unwrap();
        assert!(reg.verify(&[], false).is_err(), "offset {at}");
    }
    fs::write(&p, &orig).unwrap();
    reg.verify(&[], false).unwrap();
    // A renamed training directory fails.
    let other = reg.training_dir(&"0".repeat(64));
    fs::rename(&tdir, &other).unwrap();
    assert!(reg.verify(&[], false).is_err());
    fs::rename(&other, &tdir).unwrap();
    // A record present with other bytes is refused.
    let mut b = orig.clone();
    let last = b.len() - 5;
    b[last] ^= 1;
    fs::write(&p, &b).unwrap();
    assert!(matches!(
        reg.add_training(&dir).unwrap_err(),
        TrainingError::Exists(_)
    ));
}

#[test]
fn add_training_refusals() {
    let f = fixture();
    // A bad record: a flipped byte of the trainer's output.
    let s = Scratch::new("training-bad");
    let (reg, dir) = copy(&s, &f.pass);
    let p = dir.join(TRAINING_INPUT);
    let mut b = fs::read(&p).unwrap();
    b[20] ^= 1;
    fs::write(&p, b).unwrap();
    assert!(matches!(
        reg.add_training(&dir).unwrap_err(),
        TrainingError::BadRecord(_)
    ));
    drop(s);
    assert!(matches!(
        refusal("t-missing", |i| i.episodes[0].entry_id = [7; 32]),
        TrainingError::MissingEntry(_)
    ));
    assert!(matches!(
        refusal("t-mismatch", |i| i.policy_after = [4; 32]),
        TrainingError::Mismatch(_)
    ));
    assert!(matches!(
        refusal("t-overlap", |i| i.block.noise_seeds[0] = 101),
        TrainingError::Seeds(_)
    ));
    assert!(matches!(
        refusal("t-rule", |i| i.episodes[0].seed += 1),
        TrainingError::Seeds(_)
    ));
    assert!(matches!(
        refusal("t-ntrain", |i| i.block.n_train = 2),
        TrainingError::Counts(_)
    ));
    assert!(matches!(
        refusal("t-neval", |i| i.block.n_eval = 11),
        TrainingError::Counts(_)
    ));
    assert!(matches!(
        refusal("t-one-per-seed", |i| {
            let k = i
                .episodes
                .iter()
                .position(|e| e.role == EvalRole::Control)
                .unwrap();
            i.episodes.remove(k);
        }),
        TrainingError::Counts(_)
    ));
    assert!(matches!(
        refusal("t-scenario", |i| i.block.scenario_hash = [1; 32]),
        TrainingError::Mismatch(m) if m.contains("scenario hash")
    ));
    assert!(matches!(
        refusal("t-direction", |i| i.block.direction = Direction::Lower),
        TrainingError::BadRecord(_)
    ));
    assert!(matches!(
        refusal("t-same", |i| i.policy_after = i.policy_before),
        TrainingError::SamePolicy
    ));
    let (seed, stored) = f.stored_control;
    assert!(matches!(
        refusal("t-stored-eval", |i| {
            let e = i
                .episodes
                .iter_mut()
                .find(|e| e.role == EvalRole::Control && e.seed == seed)
                .unwrap();
            e.entry_id = stored;
        }),
        TrainingError::Evaluation(_)
    ));
    // The evidence conditions of the block are checked before the
    // episodes (whose `training_ref` a changed block no longer matches);
    // `nu = 0` is a verdict (`t-flat` below and `training::criterion`).
    assert!(matches!(
        refusal("t-neval-min", |i| i.block.n_eval = 9),
        TrainingError::Evidence(_)
    ));
    assert!(matches!(
        refusal("t-mlearn", |i| i.block.m_learn = Decimal::new(15, 1)),
        TrainingError::Evidence(_)
    ));
    // The evidence of the episodes: n_act, n_fill on the controlled
    // agent's account.
    for (name, i) in [("t-nact", &f.n_act), ("t-nfill", &f.n_fill)] {
        let s = Scratch::new(name);
        let (reg, dir) = copy(&s, i);
        let e = reg.add_training(&dir).unwrap_err();
        assert!(matches!(e, TrainingError::Evidence(_)), "{name}: {e}");
    }
    // nu = 0 (every policy silent) is recorded as a negative result, not
    // refused (XM6-11), and verifies.
    let s = Scratch::new("t-flat");
    let (reg, dir) = copy(&s, &f.flat);
    let id = reg.add_training(&dir).expect("a negative result");
    let (rec, _) =
        TrainingRecord::from_file(&fs::read(reg.training_dir(&id).join(TRAINING)).unwrap())
            .unwrap();
    assert_eq!(rec.scores.nu, Decimal::ZERO);
    assert!(!rec.scores.passed, "{:?}", rec.scores);
    reg.verify(&[], false).unwrap();
    // An absent (silent) account under a floor above 0 still fails.
    let s = Scratch::new("t-flat-floor");
    let (reg, dir) = copy(&s, &f.flat_floor);
    let e = reg.add_training(&dir).unwrap_err();
    assert!(matches!(e, TrainingError::Evidence(_)), "{e}");
    // An account that is not the controlled agent's.
    let s = Scratch::new("t-account");
    let (reg, dir) = copy(&s, &f.account);
    let e = reg.add_training(&dir).unwrap_err();
    assert!(e.to_string().contains("controlled agent"), "{e}");
}

#[test]
fn reproduce_recomputes_the_scores() {
    let s = Scratch::new("training-scores");
    let (reg, dir) = copy(&s, &fixture().pass);
    let id = reg.add_training(&dir).unwrap();
    let one = Selection {
        ids: vec![fixture().plain.clone()],
        ..Selection::default()
    };
    assert!(reg.reproduce_as(&one, &clean()).unwrap().ok());
    // A record whose stored score differs, rehashed and renamed: verify
    // passes, reproduce fails.
    let tdir = reg.training_dir(&id);
    let (mut rec, _) = TrainingRecord::from_file(&fs::read(tdir.join(TRAINING)).unwrap()).unwrap();
    rec.scores.episodes[0].1 += Decimal::new(1, 6);
    let (file, tid) = rec.to_file().unwrap();
    fs::remove_dir_all(&tdir).unwrap();
    let new = reg.training_dir(&hex(&tid));
    fs::create_dir_all(&new).unwrap();
    fs::write(new.join(TRAINING), file).unwrap();
    reg.verify(&[], false).unwrap();
    assert!(reg.reproduce_as(&one, &clean()).is_err());
}

fn gate_lines(names: &[(&str, &str)], training: Option<&str>) -> String {
    let mut lines: Vec<String> = names
        .iter()
        .map(|(n, id)| format!("scenario {n} {id}"))
        .collect();
    if let Some(t) = training {
        lines.push(format!("training {t}"));
    }
    lines.sort();
    lines.iter().map(|l| format!("{l}\n")).collect()
}

const NAMES: [&str; 5] = [
    "expiry-pinning",
    "funding-squeeze",
    "jump-crash",
    "liquidity-withdrawal",
    "vol-spike",
];

#[test]
fn the_gate_list_checks_scenarios_and_training() {
    let f = fixture();
    let s = Scratch::new("gate-09b");
    let (reg, dir) = copy(&s, &f.pass);
    let tid = reg.add_training(&dir).unwrap();
    let plain = f.plain.as_str();
    let gate = reg.root().join("gate.txt");
    // DES-SCEN's library: the R-M2 tiny entry is another scenario.
    let all: Vec<(&str, &str)> = NAMES.iter().map(|n| (*n, plain)).collect();
    fs::write(&gate, gate_lines(&all, Some(&tid))).unwrap();
    let e = reg.verify(&[], true).unwrap_err();
    assert!(e.reason.contains("is not the scenario"), "{e}");
    // With the five names bound to the tiny entry's scenario hash, the
    // gate passes, and every check of section 8 bites.
    let m = read_manifest(&reg.entry_dir(plain));
    let h = xynthex_tape::identity::scenario_hash(&m).unwrap();
    let map: BTreeMap<String, [u8; 32]> = NAMES.iter().map(|n| ((*n).to_owned(), h)).collect();
    let reg = Registry::new(s.join("registry"))
        .with_store(s.join("store"))
        .with_gate_scenarios(map);
    reg.verify(&[], true).unwrap();
    // The gate entries: the five scenario lines' entry and every episode
    // of the training record, the 40 evaluation episodes and the training
    // ones (XM5-18).
    let report = reg
        .reproduce_as(
            &Selection {
                gate: true,
                commit: Some(COMMIT.to_owned()),
                ..Selection::default()
            },
            &clean(),
        )
        .unwrap();
    assert_eq!(
        report.reproduced.len(),
        41 + f
            .pass
            .episodes
            .iter()
            .filter(|e| e.role == EvalRole::Training)
            .count(),
        "{report:?}"
    );
    // A flipped byte in a scenario name.
    let good = gate_lines(&all, Some(&tid));
    let bad = good.replacen("jump-crash", "jump-crasi", 1);
    fs::write(&gate, bad).unwrap();
    assert!(reg.verify(&[], true).is_err());
    // No training line; one scenario missing.
    fs::write(&gate, gate_lines(&all, None)).unwrap();
    assert!(reg.verify(&[], true).is_err());
    fs::write(&gate, gate_lines(&all[1..], Some(&tid))).unwrap();
    assert!(reg.verify(&[], true).is_err());
    // A training line naming no record.
    fs::write(&gate, gate_lines(&all, Some(&"0".repeat(64)))).unwrap();
    assert!(reg.verify(&[], true).is_err());
    fs::write(&gate, &good).unwrap();
    reg.verify(&[], true).unwrap();
    // A training record whose criterion fails is no gate record.
    let fail_dir = s.join("fail-trainer");
    fs::create_dir_all(&fail_dir).unwrap();
    fs::write(fail_dir.join(TRAINING_INPUT), f.fail.to_file().unwrap()).unwrap();
    let fid = reg.add_training(&fail_dir).unwrap();
    fs::write(&gate, gate_lines(&all, Some(&fid))).unwrap();
    let e = reg.verify(&[], true).unwrap_err();
    assert!(e.reason.contains("criterion"), "{e}");
    fs::write(&gate, &good).unwrap();
    // Retire refuses a gate entry, the gate's record and an evaluation
    // episode of it.
    assert!(matches!(
        reg.retire(plain).unwrap_err(),
        RetireError::Gate(_)
    ));
    assert!(matches!(
        reg.retire(&tid).unwrap_err(),
        RetireError::Gate(_)
    ));
    let eval = hex(&f.pass.episodes[1].entry_id);
    assert!(matches!(
        reg.retire(&eval).unwrap_err(),
        RetireError::Gate(_)
    ));
}

#[test]
fn retire_leaves_tombstones() {
    let f = fixture();
    let s = Scratch::new("retire");
    let (reg, dir) = copy(&s, &f.pass);
    // A non gate entry leaves a tombstone and verifies.
    let stored = hex(&f.stored_control.1);
    assert_eq!(reg.retire(&stored).unwrap(), vec![stored.clone()]);
    reg.verify(&[], false).unwrap();
    let retired = fs::read_to_string(reg.root().join("retired.txt")).unwrap();
    assert!(
        retired.starts_with(&format!("{stored} {COMMIT}\n")),
        "{retired}"
    );
    // A retired id is refused.
    assert!(matches!(
        reg.retire(&stored).unwrap_err(),
        RetireError::Retired(_)
    ));
    // A flipped byte of retired.txt fails verify.
    let p = reg.root().join("retired.txt");
    let orig = fs::read(&p).unwrap();
    for at in 0..orig.len() {
        let mut b = orig.clone();
        b[at] ^= 1;
        fs::write(&p, &b).unwrap();
        assert!(reg.verify(&[], false).is_err(), "offset {at}");
    }
    fs::write(&p, &orig).unwrap();
    // An entry a training record lists is refused; the record retires
    // with every entry it lists.
    let tid = reg.add_training(&dir).unwrap();
    let listed = hex(&f.pass.episodes[0].entry_id);
    assert!(matches!(
        reg.retire(&listed).unwrap_err(),
        RetireError::Listed(..)
    ));
    // A record whose entries another record lists is refused, both ways.
    let dir2 = s.join("trainer2");
    fs::create_dir_all(&dir2).unwrap();
    fs::write(dir2.join(TRAINING_INPUT), f.pass2.to_file().unwrap()).unwrap();
    let tid2 = reg.add_training(&dir2).unwrap();
    assert!(matches!(
        reg.retire(&tid).unwrap_err(),
        RetireError::Listed(..)
    ));
    assert!(matches!(
        reg.retire(&tid2).unwrap_err(),
        RetireError::Listed(..)
    ));
    fs::remove_dir_all(reg.training_dir(&tid2)).unwrap();
    let before = reg.verify(&[], false).unwrap().entries;
    let gone = reg.retire(&tid).unwrap();
    assert_eq!(gone.len(), 42);
    let v = reg.verify(&[], false).unwrap();
    assert_eq!(v.entries, before - 41);
    // A tombstone with a directory fails verify.
    fs::create_dir_all(reg.entry_dir(&listed)).unwrap();
    assert!(reg.verify(&[], false).is_err());
    fs::remove_dir_all(reg.entry_dir(&listed)).unwrap();
    reg.verify(&[], false).unwrap();
    // A retire cut after its tombstone: verify fails; a retry completes
    // it, and so does repair.
    let cut = |id: &str| {
        let text = fs::read_to_string(&p).unwrap();
        let body_len = text[..text.len() - 1].rfind('\n').map_or(0, |i| i + 1);
        let mut lines: Vec<String> = text[..body_len].lines().map(str::to_owned).collect();
        lines.push(format!("{id} {COMMIT}"));
        lines.sort();
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let hash = hex(&blake3(body.as_bytes()));
        fs::write(&p, format!("{body}{hash}\n")).unwrap();
    };
    let plain = f.plain.clone();
    cut(&plain);
    assert!(reg.verify(&[], false).is_err());
    assert_eq!(reg.retire(&plain).unwrap(), vec![plain.clone()]);
    reg.verify(&[], false).unwrap();
    assert!(matches!(
        reg.retire(&plain).unwrap_err(),
        RetireError::Retired(_)
    ));
    let other = hex(&f.fail.episodes[0].entry_id);
    cut(&other);
    assert!(reg.verify(&[], false).is_err());
    reg.repair().unwrap();
    assert!(fs::symlink_metadata(reg.entry_dir(&other)).is_err());
}

/// XM5-16b: a library scenario entry carries the parity frames of its
/// chains (DES-METRICS 6 and 10, schema 2): the vol spike, two compressed
/// days of R-M3, added to the registry; its stored `results.xr` reads back
/// with one frame per listed option expiry, by expiry, none gated (R-M3 has
/// no parity arbitrageur), and more than one chain.
#[test]
fn a_library_entry_carries_the_parity_frames_of_its_chains() {
    use xynthex_core::venue::{VenueInput, VenueOutput, VenueStep};
    use xynthex_driver::scheduler::Afap;
    use xynthex_scenarios::rfull::{RFullConfig, run_with_mode};
    use xynthex_scenarios::run_files::{run_steps, write_rfull_run};
    use xynthex_types::Decimal;
    let s = Scratch::new("library-chains");
    let reg = registry(&s);
    let dir = s.join("run");
    let cfg = RFullConfig::vol_spike(xynthex_scenarios::library::VOL_SPIKE_SEED);
    let live = run_with_mode(&cfg, &mut Afap, true);
    write_rfull_run(&dir, &cfg, &live, fp()).unwrap();
    rewrite(&dir, |m| {
        m.build.git_commit = COMMIT.to_owned();
        m.build.dirty = false;
    });
    let id = id_of(&reg.add_as(&dir, false, &clean()).unwrap());
    let bytes = fs::read(reg.entry_dir(&id).join(xynthex_registry::RESULTS)).unwrap();
    let results = xynthex_metrics::results::read(&bytes).unwrap();
    // The option expiries the run listed.
    let steps = run_steps(&dir, &fp()).unwrap();
    let mut expiries: Vec<_> = steps
        .outputs
        .iter()
        .flatten()
        .filter_map(|o| match o {
            VenueOutput::Listed(s, _, _) => Some(s),
            _ => None,
        })
        .filter(|s| matches!(s.spec().kind, xynthex_types::InstrumentKind::Option { .. }))
        .filter_map(|s| s.spec().dated.map(|d| d.expiry))
        .collect();
    expiries.sort();
    expiries.dedup();
    assert!(expiries.len() > 1, "{expiries:?}");
    let got: Vec<_> = results.parity.iter().map(|p| p.expiry).collect();
    assert_eq!(got, expiries);
    assert!(results.parity.iter().all(|p| !p.gated));
    // A chain whose sampling window the run never reaches has a frame
    // with no strike: a strike enters at its first sampled view.
    assert!(
        results
            .parity
            .iter()
            .any(|p| p.strikes.iter().any(|k| k.counts[0] > 0))
    );
    for p in &results.parity {
        assert!(p.strikes.iter().all(|k| k.counts[2] == 0), "{p:?}");
    }
    for a in &results.accounts {
        assert!(a.equity_rounding.abs() <= a.equity_bound, "{a:?}");
    }
    // A refresh strike is sampled from its own listing only: chain
    // 1000012000000000, strike 800, counts exactly the collateral views
    // from its listing within the chain's window.
    let expiry = xynthex_types::SimTime(1_000_012_000_000_000);
    let chains = xynthex_scenarios::rfull::parity_chains(&cfg, &steps.inputs, &steps.outputs)
        .expect("q_min");
    let chain = chains.iter().find(|c| c.expiry == expiry).unwrap();
    let k = Decimal::from(800);
    let i = chain.strikes.iter().position(|s| s.strike == k).unwrap();
    let from = chain.listed_at[i];
    let opened = chain.listed_at.iter().min().copied().unwrap();
    assert!(
        from > opened,
        "800 is a refresh strike: {:?}",
        chain
            .strikes
            .iter()
            .map(|s| s.strike)
            .zip(&chain.listed_at)
            .collect::<Vec<_>>()
    );
    let views = steps
        .inputs
        .iter()
        .filter(|(_, t, i)| {
            matches!(i, VenueInput::Step(VenueStep::Collateral))
                && *t >= from
                && *t >= chain.params.warm_until
                && *t < chain.params.window_opens
        })
        .count() as u64;
    let frame = results.parity.iter().find(|p| p.expiry == expiry).unwrap();
    let strike = frame.strikes.iter().find(|s| s.strike == k).unwrap();
    assert!(views > 0);
    assert_eq!(strike.counts[0], views, "sampled");
    assert!(strike.counts[1] <= views, "eligible");
    let j = chain.listed_at.iter().position(|t| *t == opened).unwrap();
    let first = frame
        .strikes
        .iter()
        .find(|s| s.strike == chain.strikes[j].strike)
        .unwrap();
    assert!(first.counts[0] > views, "{first:?}");
    reg.verify(&[], false).unwrap();
}

/// XM5-16b: the gated chain of a short R-FULL is the parity arbitrageur's
/// (the second future at the first listing), and its strikes are those of
/// that listing. `seconds(1, 5)` is `short(1, 3)` cut to 5 s: the same
/// start and first listing, so the same arbitrageur's chain, at a cost the
/// debug `make ci` can pay.
#[test]
fn the_gated_rfull_chain_is_the_arbitrageurs() {
    use xynthex_driver::scheduler::Afap;
    use xynthex_scenarios::rfull::{RFullConfig, parity_chains, run_with_mode};
    use xynthex_scenarios::run_files::{run_steps, write_rfull_run};
    let s = Scratch::new("rfull-gated");
    let dir = s.join("run");
    let cfg = RFullConfig::seconds(1, 5);
    let live = run_with_mode(&cfg, &mut Afap, true);
    write_rfull_run(&dir, &cfg, &live, fp()).unwrap();
    let steps = run_steps(&dir, &fp()).unwrap();
    let chains = parity_chains(&cfg, &steps.inputs, &steps.outputs).expect("q_min");
    let gated: Vec<_> = chains.iter().filter(|c| c.gated).collect();
    let [g] = &gated[..] else {
        panic!("one gated chain: {gated:?}");
    };
    assert_eq!(g.expiry, xynthex_types::SimTime(1_800_000_000_000_000_000));
    assert!(!g.strikes.is_empty());
    assert!(g.listed_at.iter().all(|t| *t == g.listed_at[0]));
}

// ------------------------------------------------------------- XM6-25: forms

/// The files of an entry directory, sorted.
fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

fn record_of(reg: &Registry, id: &str) -> EntryRecord {
    EntryRecord::from_file(&fs::read(reg.entry_dir(id).join("entry.xm")).unwrap()).unwrap()
}

/// 12.3: an episode entry stores the files of its form only, in a format 2
/// record; it verifies and reproduces from its tape with no `outputs.xt`;
/// the same run in another form is a collision.
#[test]
fn an_episode_entry_round_trips() {
    let s = Scratch::new("episode");
    let reg = registry(&s);
    let dir = s.join("episode-run");
    lockstep_with(
        &dir,
        EvalRole::Training,
        [3; 32],
        7,
        [9; 32],
        3,
        Act::RoundTrips,
    );
    let id = id_of(&reg.add_with(&dir, false, Form::Episode, &clean()).unwrap());
    assert_eq!(
        listing(&reg.entry_dir(&id)),
        [
            "entry.xm",
            "executions.txt",
            "index.xt",
            "inputs.xt",
            "manifest.json",
            "manifest.xm",
            "summary.xr"
        ]
    );
    let record = record_of(&reg, &id);
    assert_eq!(
        (record.format, record.form),
        (ENTRY_FORMAT_2, Form::Episode)
    );
    reg.verify(&[], false).unwrap();
    let report = reg.reproduce_as(&Selection::default(), &clean()).unwrap();
    assert!(report.ok() && report.reproduced.len() == 1, "{report:?}");
    // One run, one form: a full add of it is a collision (4.1).
    assert_eq!(
        reg.add_as(&dir, false, &clean()).unwrap_err(),
        AddError::Collision(id.clone())
    );
    // A second execution in the same form is recorded.
    new_execution(&dir);
    assert!(matches!(
        reg.add_with(&dir, false, Form::Episode, &clean()).unwrap(),
        Added::Execution { .. }
    ));
    reg.verify(&[], false).unwrap();
}

/// 12.2 and 12.3: the refusals of `--form`.
#[test]
fn add_refuses_a_form_that_does_not_fit() {
    let s = Scratch::new("forms");
    let reg = registry(&s);
    let plain = run_dir(&s.join("plain"));
    let is_form = |e: AddError, f: &str| match e {
        AddError::Form { form, .. } => assert_eq!(form, f),
        e => panic!("{e:?}"),
    };
    // No lockstep group.
    is_form(
        reg.add_with(&plain, false, Form::Episode, &clean())
            .unwrap_err(),
        "episode",
    );
    // No benchmark group.
    is_form(
        reg.add_with(&plain, false, Form::Tapeless, &clean())
            .unwrap_err(),
        "tapeless",
    );
    // A Baseline role from a lockstep group, as an episode.
    let base = s.join("baseline");
    lockstep(&base, EvalRole::Baseline, 3);
    is_form(
        reg.add_with(&base, false, Form::Episode, &clean())
            .unwrap_err(),
        "episode",
    );
    // An episode that persists its outputs.
    let persisted = s.join("persisted");
    lockstep(&persisted, EvalRole::Training, 3);
    is_form(
        reg.add_with(&persisted, false, Form::Episode, &clean())
            .unwrap_err(),
        "episode",
    );
    assert_eq!(listing(&reg.root().join("entries")), Vec::<String>::new());
}

/// Rewrites the record of an entry after its listed files changed: the
/// `files` hashes only (the id does not cover them).
fn rehash_files(reg: &Registry, id: &str) {
    let dir = reg.entry_dir(id);
    let mut record = record_of(reg, id);
    let files = record
        .files
        .as_slice()
        .iter()
        .map(|(n, _, _)| {
            let b = fs::read(dir.join(n)).unwrap();
            (n.clone(), b.len() as u64, blake3(&b))
        })
        .collect();
    record.files = SortedVec::new(files).unwrap();
    fs::write(dir.join("entry.xm"), record.to_file().unwrap()).unwrap();
}

/// 12.3 and 12.8: a summary altered with its hashes rewritten passes
/// `verify` and fails `reproduce`; a flipped byte in it, or a summary
/// whose frames do not fit its header, fails `verify`.
#[test]
fn an_altered_summary_passes_verify_and_fails_reproduce() {
    let s = Scratch::new("summary");
    let reg = registry(&s);
    let a = s.join("episode-a");
    lockstep_with(&a, EvalRole::Training, [3; 32], 7, [9; 32], 3, Act::Once);
    let b = s.join("episode-b");
    lockstep_with(
        &b,
        EvalRole::Training,
        [3; 32],
        8,
        [9; 32],
        3,
        Act::RoundTrips,
    );
    let ia = id_of(&reg.add_with(&a, false, Form::Episode, &clean()).unwrap());
    let ib = id_of(&reg.add_with(&b, false, Form::Episode, &clean()).unwrap());
    let sa = reg.entry_dir(&ia).join("summary.xr");
    let sb = fs::read(reg.entry_dir(&ib).join("summary.xr")).unwrap();
    assert_ne!(fs::read(&sa).unwrap(), sb);
    let original = fs::read(&sa).unwrap();
    // A flipped byte: the record's hash, then the frame CRC.
    let mut flipped = original.clone();
    flipped[10] ^= 1;
    fs::write(&sa, &flipped).unwrap();
    assert!(reg.verify(&[], false).is_err());
    rehash_files(&reg, &ia);
    let e = reg.verify(&[], false).unwrap_err();
    assert!(e.path.ends_with("summary.xr"), "{e}");
    // Another run's summary, hashes rewritten: verify passes.
    fs::write(&sa, &sb).unwrap();
    rehash_files(&reg, &ia);
    reg.verify(&[], false).unwrap();
    let sel = Selection {
        ids: vec![ia.clone()],
        ..Selection::default()
    };
    let report = reg.reproduce_as(&sel, &clean()).unwrap();
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert!(report.failed[0].1.starts_with("summary"), "{report:?}");
    // A summary of the header alone: its frames do not fit the header.
    let header_only = {
        let mut r = xynthex_tape::frame::FrameReader::new(&original[..], "summary.xr");
        match r.next_frame().unwrap() {
            xynthex_tape::frame::Next::Frame(f) => f.bytes.to_vec(),
            _ => panic!(),
        }
    };
    fs::write(&sa, header_only).unwrap();
    rehash_files(&reg, &ia);
    let e = reg.verify(&[], false).unwrap_err();
    assert!(e.path.ends_with("summary.xr"), "{e}");
}

/// 12.3: an entry record of format 1 (X-M5) still verifies, keeps its id
/// and bytes, and a second execution of it keeps its format 1 record; a
/// format 1 record cannot carry another form, and an unknown format fails.
#[test]
fn a_format_1_entry_keeps_its_bytes_and_id() {
    let s = Scratch::new("format1");
    let reg = registry(&s);
    let dir = run_dir(&s.join("run"));
    let id = id_of(&reg.add_as(&dir, false, &clean()).unwrap());
    let path = reg.entry_dir(&id).join("entry.xm");
    let mut record = record_of(&reg, &id);
    assert_eq!((record.format, record.form), (ENTRY_FORMAT_2, Form::Full));
    record.format = REGISTRY_FORMAT;
    let v1 = record.to_file().unwrap();
    fs::write(&path, &v1).unwrap();
    reg.verify(&[], false).unwrap();
    assert_eq!(hex(&record_of(&reg, &id).entry_id), id);
    new_execution(&dir);
    assert!(matches!(
        reg.add_as(&dir, false, &clean()).unwrap(),
        Added::Execution { .. }
    ));
    assert_eq!(fs::read(&path).unwrap(), v1);
    reg.verify(&[], false).unwrap();
    record.form = Form::Episode;
    assert!(record.to_file().is_err());
    record.format = 3;
    record.form = Form::Full;
    assert!(record.to_file().is_err());
}

/// 12.3: the form decides the files: a full record listing `summary.xr`,
/// or an episode entry with `results.xr` beside it, fails `verify`.
#[test]
fn the_form_decides_the_files() {
    let s = Scratch::new("formfiles");
    let reg = registry(&s);
    let dir = s.join("episode-run");
    lockstep_with(
        &dir,
        EvalRole::Training,
        [3; 32],
        7,
        [9; 32],
        3,
        Act::Silent,
    );
    let id = id_of(&reg.add_with(&dir, false, Form::Episode, &clean()).unwrap());
    let entry = reg.entry_dir(&id);
    fs::write(entry.join("results.xr"), b"x").unwrap();
    assert!(reg.verify(&[], false).is_err());
    fs::remove_file(entry.join("results.xr")).unwrap();
    reg.verify(&[], false).unwrap();
    let mut record = record_of(&reg, &id);
    record.form = Form::Full;
    fs::write(entry.join("entry.xm"), record.to_file().unwrap()).unwrap();
    let e = reg.verify(&[], false).unwrap_err();
    assert!(e.reason.contains("summary.xr"), "{e}");
}

/// 12.3: a training record with a format 1 block lists full entries only;
/// an episode of form `episode` is refused.
#[test]
fn add_training_refuses_an_episode_form_under_a_format_1_block() {
    let f = fixture();
    let s = Scratch::new("training-form");
    let (reg, dir) = copy(&s, &f.pass);
    let id = hex(&f.pass.episodes[0].entry_id);
    let path = reg.entry_dir(&id).join("entry.xm");
    let mut record = EntryRecord::from_file(&fs::read(&path).unwrap()).unwrap();
    record.format = ENTRY_FORMAT_2;
    record.form = Form::Episode;
    fs::write(&path, record.to_file().unwrap()).unwrap();
    match reg.add_training(&dir).unwrap_err() {
        TrainingError::Mismatch(why) => assert!(why.contains("form episode"), "{why}"),
        e => panic!("{e:?}"),
    }
}

/// 12.3: `verify` refuses an episode entry whose run persisted its outputs
/// or whose role is Baseline, even with every hash and the id rewritten.
#[test]
fn verify_refuses_an_episode_with_outputs_or_role_baseline() {
    let check = |name: &str, alter: &dyn Fn(&mut Manifest), want: &str| {
        let s = Scratch::new(name);
        let reg = registry(&s);
        let dir = s.join("episode-run");
        lockstep_with(
            &dir,
            EvalRole::Training,
            [3; 32],
            7,
            [9; 32],
            3,
            Act::Silent,
        );
        let id = id_of(&reg.add_with(&dir, false, Form::Episode, &clean()).unwrap());
        let entry = reg.entry_dir(&id);
        rewrite(&entry, alter);
        let mut record = record_of(&reg, &id);
        let (m, mh) = Manifest::from_file(&fs::read(entry.join(MANIFEST)).unwrap()).unwrap();
        record.manifest_hash = mh;
        record.role = m.lockstep.as_ref().unwrap().role;
        record.entry_id = entry_id(
            &mh,
            &record.input_hash,
            &record.output_hash,
            &record.results_hash,
        )
        .unwrap();
        let files = record
            .files
            .as_slice()
            .iter()
            .map(|(n, _, _)| {
                let b = fs::read(entry.join(n)).unwrap();
                (n.clone(), b.len() as u64, blake3(&b))
            })
            .collect();
        record.files = SortedVec::new(files).unwrap();
        fs::write(entry.join("entry.xm"), record.to_file().unwrap()).unwrap();
        fs::write(entry.join("manifest.json"), m.to_json()).unwrap();
        let new = hex(&record.entry_id);
        fs::rename(&entry, reg.entry_dir(&new)).unwrap();
        reg.rewrite_index().unwrap();
        let e = reg.verify(&[], false).unwrap_err();
        assert!(e.reason.contains(want), "{e}");
    };
    check(
        "episode-baseline",
        &|m| m.lockstep.as_mut().unwrap().role = EvalRole::Baseline,
        "role Baseline",
    );
    check(
        "episode-outputs",
        &|m| m.results.as_mut().unwrap().outputs_persisted = true,
        "persisted",
    );
}

// ------------------------------------------- XM6-25 part 2: the benchmark

use xynthex_registry::bench::{
    BENCHMARK_INPUT, BenchError, BenchmarkInput, BenchmarkRecord, RowInput,
};
use xynthex_registry::training2::{
    MODE_LINEAR_IMPACT, Member, TRAINING_INPUT_2, TrainingBlock2, TrainingInput2, point_hash,
    sample_block,
};
use xynthex_tape::manifest::BenchmarkGroup;

/// The gate name of the fixture's one benchmark row.
const ROW: &str = "row";

/// A lockstep episode for the benchmark fixture: the R-M2 lockstep variant
/// with one or two controlled agents, each with `policy`, outputs hashed
/// only (form `episode`).
#[allow(clippy::too_many_arguments)]
fn bench_episode(
    dir: &Path,
    two: bool,
    feedback: bool,
    role: EvalRole,
    policy: [u8; 32],
    seed: u64,
    training_ref: [u8; 32],
    act: Act,
) {
    use xynthex_core::orders::{OrderKind, Side};
    use xynthex_driver::agent::AgentCommand;
    use xynthex_scenarios::lockstep::LockstepRm2Run;
    use xynthex_tape::manifest::LockstepEnd;
    use xynthex_types::Lots;

    let mut scenario = tiny_lockstep();
    if let Some(c) = scenario.base.controlled.as_mut() {
        c.second = two;
    }
    if two {
        // The second slot takes the noise trader's account.
        scenario.base.noise_every = 0;
    }
    if feedback {
        // The feedback runs (gate item 1): linear-impact, recorded in each
        // episode's manifest, which `verify --gate` reads (XM6-23).
        scenario.base.feedback = xynthex_driver::fundamental::Feedback::LinearImpact(
            xynthex_driver::fundamental::LinearImpactParams {
                lambda: Decimal::new(1, 5),
                instruments: xynthex_driver::fundamental::FeedbackKinds::DEFAULT,
                cap: Decimal::new(1, 2),
            },
        );
    }
    let mut live = LockstepRm2Run::start(&scenario, seed).unwrap();
    for k in 0..10 {
        match live.run_until_decision().unwrap() {
            xynthex_driver::lockstep::Step::Decision(d) => {
                let trade = match act {
                    Act::Silent => false,
                    Act::Once => k == 0,
                    Act::RoundTrips => true,
                };
                let commands: Vec<AgentCommand> = if trade {
                    [Side::Buy, Side::Sell]
                        .into_iter()
                        .map(|side| AgentCommand::New {
                            instrument: xynthex_scenarios::rm2::SPOT_ID,
                            side,
                            qty: Lots(1),
                            kind: OrderKind::Market,
                            cl_ord_id: None,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let actions = d
                    .agents
                    .iter()
                    .map(|(a, deliveries)| (*a, vec![(deliveries.len() - 1, commands.clone())]))
                    .collect();
                live.submit(&actions).unwrap();
            }
            xynthex_driver::lockstep::Step::Ended(_) => panic!("ended early"),
        }
    }
    let results = live.end(LockstepEnd::Truncated).unwrap();
    let _ = fs::remove_dir_all(dir);
    let ids: Vec<(u32, [u8; 32])> = if two {
        vec![(2, policy), (3, policy)]
    } else {
        vec![(2, policy)]
    };
    xynthex_scenarios::run_files::write_lockstep_episode(
        dir,
        &scenario.config(seed),
        &live.tape().tape,
        live.sealed_core()
            .unwrap()
            .venue
            .exchange()
            .ledger()
            .journal(),
        Lockstep {
            max_commands: 4,
            role,
            training_ref: Some(training_ref),
            agents: SortedVec::new(ids).unwrap(),
        },
        results.lockstep.clone(),
        &[],
        results.run.end,
        fp(),
    )
    .unwrap();
    rewrite(dir, |m| {
        m.build.git_commit = COMMIT.to_owned();
        m.build.dirty = false;
    });
}

/// The in process configuration a baseline of the fixture runs: the
/// lockstep variant's base with no controlled agent.
fn in_process(seed: u64) -> Rm2Config {
    let mut cfg = tiny_lockstep().base;
    cfg.controlled = None;
    cfg.seed = seed;
    cfg
}

/// An in process run with a benchmark group, tier `CrossPlatform`.
fn bench_baseline(dir: &Path, cfg: &Rm2Config, group: BenchmarkGroup) {
    let _ = fs::remove_dir_all(dir);
    write_run(dir, cfg, &run(cfg), fp()).unwrap();
    rewrite(dir, |m| {
        m.build.git_commit = COMMIT.to_owned();
        m.build.dirty = false;
        m.benchmark = Some(group);
    });
}

fn group(b: &TrainingBlock2, role: EvalRole, member: &Member, point: u8) -> BenchmarkGroup {
    BenchmarkGroup {
        role,
        training_ref: b.training_ref().unwrap(),
        baseline: member.id.clone(),
        point,
        point_hash: member
            .points
            .get(usize::from(point))
            .map_or([0; 32], |p| p.1),
        fixed: SortedVec::from_unsorted(vec![
            ("max_steps".to_owned(), Decimal::from(b.profile.max_steps)),
            ("n_active".to_owned(), Decimal::from(member.n_active)),
            ("step_ns".to_owned(), Decimal::from(b.profile.step_ns)),
        ])
        .unwrap(),
        agents: b.agents.clone(),
        spec_id: b.profile.spec_id.clone(),
    }
}

/// Adds the training runs of a format 2 block and its record; the
/// training episodes go to the store. Returns the training id.
fn bench_training(
    reg: &Registry,
    base: &Path,
    b: &TrainingBlock2,
    two: bool,
    feedback: bool,
    eval: &dyn Fn(EvalRole) -> Act,
) -> String {
    let tref = b.training_ref().unwrap();
    let mut plans: Vec<(EvalRole, u64, [u8; 32])> = b
        .training_seeds()
        .into_iter()
        .map(|(s, _, _)| (EvalRole::Training, s, BEFORE))
        .collect();
    for s in &b.eval_seeds {
        plans.push((EvalRole::Control, *s, BEFORE));
        plans.push((EvalRole::Trained, *s, AFTER));
    }
    for s in &b.noise_seeds {
        plans.push((EvalRole::NoiseFloor, *s, BEFORE));
    }
    let tag = hex(&tref)[..8].to_owned();
    let dirs: Vec<PathBuf> = plans
        .iter()
        .map(|(r, s, _)| base.join(format!("runs/episode-{tag}-{r:?}-{s}")))
        .collect();
    let jobs: Vec<_> = plans.iter().zip(&dirs).collect();
    std::thread::scope(|sc| {
        for chunk in jobs.chunks(8) {
            let hs: Vec<_> = chunk
                .iter()
                .map(|((r, s, p), d)| {
                    let act = if *r == EvalRole::Training {
                        Act::Once
                    } else {
                        eval(*r)
                    };
                    sc.spawn(move || bench_episode(d, two, feedback, *r, *p, *s, tref, act))
                })
                .collect();
            for h in hs {
                h.join().unwrap();
            }
        }
    });
    let episodes = plans
        .iter()
        .zip(&dirs)
        .map(|((r, s, _), d)| {
            let stored = *r == EvalRole::Training;
            let a = reg.add_with(d, stored, Form::Episode, &clean()).unwrap();
            Episode {
                role: *r,
                seed: *s,
                entry_id: id_bytes(&id_of(&a)),
            }
        })
        .collect();
    let input = TrainingInput2 {
        block: b.clone(),
        policy_before: BEFORE,
        policy_after: AFTER,
        episodes,
        aborted_unsealed: 0,
    };
    let dir = base.join(format!("input-{tag}"));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(TRAINING_INPUT_2), input.to_file().unwrap()).unwrap();
    reg.add_training(&dir).unwrap()
}

struct BenchFixture {
    base: PathBuf,
    row: String,
    feedback: String,
    bad_feedback: String,
    /// A block declaring linear-impact over exogenous episodes.
    exogenous_feedback: String,
    input: BenchmarkInput,
    benchmark: String,
    block: TrainingBlock2,
    /// Extra tapeless entries of seed `E_s[0]`, member `none`: another
    /// scenario, account set, `step_ns` and mode.
    odd: Vec<(&'static str, [u8; 32])>,
}

fn bench_registry(base: &Path, in_hash: [u8; 32]) -> Registry {
    bench_hooks(
        Registry::new(base.join("registry")).with_store(base.join("store")),
        in_hash,
    )
}

/// The test hooks of the benchmark fixture: one row named [`ROW`] bound to
/// its two hashes, `|E_s| = 10` and `A = 1`.
fn bench_hooks(reg: Registry, in_hash: [u8; 32]) -> Registry {
    reg.with_gate_scenarios(BTreeMap::from([(ROW.to_owned(), in_hash)]))
        .with_scenario_bindings(BTreeMap::from([(
            ROW.to_owned(),
            (bench_controlled_hash(), in_hash),
        )]))
        .with_min_e_s(10)
        .with_bench_slots(1)
}

/// The controlled scenario hash of the fixture's row: the tiny lockstep
/// variant with one slot.
fn bench_controlled_hash() -> [u8; 32] {
    static H: OnceLock<[u8; 32]> = OnceLock::new();
    *H.get_or_init(|| {
        let s = Scratch::new("bench-controlled");
        let d = s.join("episode-probe");
        bench_episode(
            &d,
            false,
            false,
            EvalRole::Training,
            BEFORE,
            1,
            [0; 32],
            Act::Silent,
        );
        xynthex_tape::identity::scenario_hash(&read_manifest(&d)).unwrap()
    })
}

/// One benchmark row on the tiny lockstep scenario (`|E_s| = 10`, the
/// fixture's lowered bound), a passing and a failing feedback run, the
/// roster `none` and `mm-grid`, `U_s` of one seed.
fn bench_fixture() -> &'static BenchFixture {
    static F: OnceLock<BenchFixture> = OnceLock::new();
    F.get_or_init(|| {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("reg-bench-fixture-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("runs")).unwrap();
        // The scenario hashes: a probe of each kind.
        let probe = base.join("runs/episode-probe");
        bench_episode(
            &probe,
            false,
            false,
            EvalRole::Training,
            BEFORE,
            1,
            [0; 32],
            Act::Silent,
        );
        let one = xynthex_tape::identity::scenario_hash(&read_manifest(&probe)).unwrap();
        bench_episode(
            &probe,
            true,
            true,
            EvalRole::Training,
            BEFORE,
            1,
            [0; 32],
            Act::Silent,
        );
        let two = xynthex_tape::identity::scenario_hash(&read_manifest(&probe)).unwrap();
        // Two slots with no feedback: the episodes of a block that declares
        // linear-impact over exogenous runs.
        bench_episode(
            &probe,
            true,
            false,
            EvalRole::Training,
            BEFORE,
            1,
            [0; 32],
            Act::Silent,
        );
        let two_exogenous = xynthex_tape::identity::scenario_hash(&read_manifest(&probe)).unwrap();
        fs::remove_dir_all(&probe).unwrap();
        let in_hash = bench_registry_hash();
        fs::create_dir_all(base.join("store")).unwrap();
        let reg = bench_registry(&base, in_hash);
        reg.init().unwrap();
        let arb = xynthex_scenarios::rm2::ARB.0;
        let second = xynthex_scenarios::rm2::SECOND.0;
        let eval = |r: EvalRole| match r {
            EvalRole::Control | EvalRole::NoiseFloor => Act::RoundTrips,
            _ => Act::Once,
        };
        // The row.
        let mut b = sample_block();
        b.scenario_hash = one;
        b.agents = vec![(2, arb)];
        b.episodes_per_instance = 2;
        if let Some(x) = b.bench.as_mut() {
            x.tuning_seeds = vec![300];
        }
        let row = bench_training(&reg, &base, &b, false, false, &eval);
        // The feedback runs: A = 2, linear-impact, no bench.
        let mut fb = sample_block();
        fb.scenario_hash = two;
        fb.agents = vec![(2, arb), (3, second)];
        fb.bench = None;
        fb.fundamental.mode = MODE_LINEAR_IMPACT.to_owned();
        fb.fundamental.feedback = true;
        fb.pool_seed = 2_000;
        fb.episodes_per_instance = 2;
        fb.eval_seeds = (500..510).collect();
        fb.noise_seeds = (600..610).collect();
        let feedback = bench_training(&reg, &base, &fb, true, true, &eval);
        let mut bad = fb.clone();
        bad.pool_seed = 3_000;
        bad.eval_seeds = (700..710).collect();
        bad.noise_seeds = (800..810).collect();
        // The trained policy plays as the control: the criterion is false.
        let bad_feedback = bench_training(&reg, &base, &bad, true, true, &|_| Act::RoundTrips);
        let mut exo = fb.clone();
        exo.scenario_hash = two_exogenous;
        exo.pool_seed = 4_000;
        exo.eval_seeds = (900..910).collect();
        exo.noise_seeds = (1_000..1_010).collect();
        let exogenous_feedback = bench_training(&reg, &base, &exo, true, false, &eval);
        // Tuning (stored) and baselines.
        let bench = b.bench.clone().unwrap();
        let grid = &bench.roster[1];
        let u = bench.tuning_seeds[0];
        let mut tuning_pts = Vec::new();
        for k in 0..8u8 {
            let d = base.join(format!("runs/tuning-{k}"));
            bench_baseline(&d, &in_process(u), group(&b, EvalRole::Tuning, grid, k));
            let a = reg.add_with(&d, true, Form::Tapeless, &clean()).unwrap();
            tuning_pts.push(vec![(u, id_bytes(&id_of(&a)))]);
        }
        let mut baselines = Vec::new();
        for m in &bench.roster {
            let mut v = Vec::new();
            for s in &b.eval_seeds {
                let d = base.join(format!("runs/baseline-{}-{s}", m.id));
                bench_baseline(&d, &in_process(*s), group(&b, EvalRole::Baseline, m, 0));
                let a = reg.add_with(&d, false, Form::Tapeless, &clean()).unwrap();
                v.push((*s, id_bytes(&id_of(&a))));
            }
            baselines.push((m.id.clone(), v));
        }
        // The odd baselines of seed E_s[0], member none.
        let s0 = b.eval_seeds[0];
        let none = &bench.roster[0];
        let mut odd = Vec::new();
        let mut add_odd = |name: &'static str, cfg: Rm2Config, g: BenchmarkGroup| {
            let d = base.join(format!("runs/odd-{name}"));
            bench_baseline(&d, &cfg, g);
            let a = reg.add_with(&d, false, Form::Tapeless, &clean()).unwrap();
            odd.push((name, id_bytes(&id_of(&a))));
        };
        let mut other = in_process(s0);
        other.duration = SimDuration::from_millis(4 * 60_000).unwrap();
        add_odd("scenario", other, group(&b, EvalRole::Baseline, none, 0));
        let mut g = group(&b, EvalRole::Baseline, none, 0);
        g.agents = vec![(2, arb), (3, second)];
        add_odd("accounts", in_process(s0), g);
        let mut g = group(&b, EvalRole::Baseline, none, 0);
        g.fixed = SortedVec::from_unsorted(vec![
            ("max_steps".to_owned(), Decimal::from(16)),
            ("n_active".to_owned(), Decimal::from(4)),
            ("step_ns".to_owned(), Decimal::from(2_000_000_000_u64)),
        ])
        .unwrap();
        add_odd("step_ns", in_process(s0), g);
        let mut cfg = in_process(s0);
        cfg.arbitrageur = !cfg.arbitrageur;
        add_odd("mode", cfg, group(&b, EvalRole::Baseline, none, 0));
        let input = BenchmarkInput {
            rows: vec![RowInput {
                scenario: ROW.to_owned(),
                training_id: id_bytes(&row),
                tuning: vec![(grid.id.clone(), tuning_pts)],
                baselines,
                pilots: vec![],
            }],
            feedback: id_bytes(&feedback),
        };
        let dir = base.join("bench-input");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(BENCHMARK_INPUT), input.to_file().unwrap()).unwrap();
        let benchmark = reg.add_benchmark(&dir).unwrap();
        let scenario_entry = hex(&input.rows[0].baselines[0].1[0].1);
        let mut gate = [
            format!("benchmark {benchmark}"),
            format!("scenario {ROW} {scenario_entry}"),
            format!("training {row}"),
            format!("training {feedback}"),
        ];
        gate.sort();
        fs::write(
            reg.root().join("gate.txt"),
            format!("{}\n", gate.join("\n")),
        )
        .unwrap();
        BenchFixture {
            base,
            row,
            feedback,
            bad_feedback,
            exogenous_feedback,
            input,
            benchmark,
            block: b,
            odd,
        }
    })
}

/// A scratch copy of the fixture's registry and store.
fn bench_copy(s: &Scratch) -> Registry {
    let f = bench_fixture();
    copy_tree(&f.base.join("registry"), &s.join("registry"));
    copy_tree(&f.base.join("store"), &s.join("store"));
    let in_hash = bench_registry_hash();
    bench_registry(&s.0, in_hash)
}

/// The in process scenario hash of the fixture's row.
fn bench_registry_hash() -> [u8; 32] {
    static H: OnceLock<[u8; 32]> = OnceLock::new();
    *H.get_or_init(|| {
        let cfg = in_process(1);
        let s = Scratch::new("bench-hash");
        let d = s.join("probe");
        write_run(&d, &cfg, &run(&cfg), fp()).unwrap();
        xynthex_tape::identity::scenario_hash(&read_manifest(&d)).unwrap()
    })
}

/// `add-benchmark` of an altered input on the fixture: the error.
fn bench_refusal(alter: impl FnOnce(&mut BenchmarkInput)) -> BenchError {
    let f = bench_fixture();
    let reg = bench_registry(&f.base, bench_registry_hash());
    let mut input = f.input.clone();
    alter(&mut input);
    let s = Scratch::new(&format!("bench-input-{}", rand_tag()));
    fs::write(s.join(BENCHMARK_INPUT), input.to_file().unwrap()).unwrap();
    reg.add_benchmark(&s.0).unwrap_err()
}

fn rand_tag() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    N.fetch_add(1, Ordering::Relaxed).to_string()
}

/// Writes a forged benchmark record into `reg` and returns its id.
fn forge(reg: &Registry, rec: &BenchmarkRecord) -> String {
    let (file, id) = rec.to_file().unwrap();
    let id = hex(&id);
    let dir = reg.benchmark_dir(&id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("benchmark.xm"), file).unwrap();
    id
}

fn the_record(reg: &Registry) -> BenchmarkRecord {
    let f = bench_fixture();
    BenchmarkRecord::from_file(
        &fs::read(reg.benchmark_dir(&f.benchmark).join("benchmark.xm")).unwrap(),
    )
    .unwrap()
    .0
}

/// 12.5: the fixture's gate verifies, prints a verdict per row, and
/// `--require-pass` follows the verdict; a tapeless entry reproduces by re
/// simulation.
#[test]
fn the_benchmark_gate_verifies_and_reports_its_rows() {
    let f = bench_fixture();
    let reg = bench_registry(&f.base, bench_registry_hash());
    let (_, report) = reg.verify_gate_verdicts(&[], false).unwrap();
    assert_eq!(report.rows.len(), 1);
    let rec = the_record(&reg);
    assert_eq!(report.rows[0].1, rec.rows[0].figures.passed);
    // A negative row passes verify --gate and fails --require-pass.
    if !report.rows[0].1 {
        let e = reg.verify_gate_verdicts(&[], true).unwrap_err();
        assert!(e.reason.contains("require-pass"), "{e}");
    } else {
        reg.verify_gate_verdicts(&[], true).unwrap();
    }
    // gate-ids: the baselines are in, the stored tuning entries with the store.
    let ids = reg.gate_ids().unwrap();
    let baseline = hex(&f.input.rows[0].baselines[1].1[0].1);
    let tuning = hex(&f.input.rows[0].tuning[0].1[0][0].1);
    assert!(ids.contains(&baseline) && ids.contains(&tuning));
    let sel = Selection {
        ids: vec![baseline, tuning],
        ..Selection::default()
    };
    let r = reg.reproduce_as(&sel, &clean()).unwrap();
    assert!(r.ok() && r.reproduced.len() == 2, "{r:?}");
    assert!(r.reproduced.iter().all(|x| x.resim == Resim::Reproduced));
}

/// 12.5 items 1 to 4 and the pilots: each refusal of `add-benchmark` names
/// what fails.
#[test]
fn add_benchmark_refusals() {
    let f = bench_fixture();
    let shape = |e: BenchError| assert!(matches!(e, BenchError::Shape(_)), "{e}");
    let vac = |e: BenchError, w: &str| match e {
        BenchError::Vacuity(m) => assert!(m.contains(w), "{m}"),
        e => panic!("{e}"),
    };
    shape(bench_refusal(|i| i.rows.clear()));
    shape(bench_refusal(|i| i.feedback = id_bytes(&f.row)));
    // A block declaring linear-impact over episodes
    // whose manifests record exogenous is refused, read from the episodes.
    match bench_refusal(|i| i.feedback = id_bytes(&f.exogenous_feedback)) {
        BenchError::Shape(m) => assert!(m.contains("records mode exogenous"), "{m}"),
        e => panic!("{e}"),
    }
    match bench_refusal(|i| i.feedback = id_bytes(&f.bad_feedback)) {
        BenchError::Training(m) => assert!(m.contains("criterion"), "{m}"),
        e => panic!("{e}"),
    }
    vac(
        bench_refusal(|i| {
            i.rows[0].baselines.remove(0);
        }),
        "members",
    );
    vac(
        bench_refusal(|i| {
            i.rows[0].tuning[0].1.pop();
        }),
        "points",
    );
    vac(
        bench_refusal(|i| i.rows[0].tuning[0].1[3].clear()),
        "missing",
    );
    vac(
        bench_refusal(|i| {
            i.rows[0].baselines[0].1.pop();
        }),
        "missing",
    );
    vac(
        bench_refusal(|i| i.rows[0].baselines[0].1[1].0 = 999),
        "outside",
    );
    vac(
        bench_refusal(|i| i.rows[0].baselines[1].1[1].0 = i.rows[0].baselines[1].1[0].0),
        "twice",
    );
    vac(
        bench_refusal(|i| i.rows[0].baselines[0].1[0].1 = [0xee; 32]),
        "nowhere",
    );
    vac(
        bench_refusal(|i| i.rows[0].pilots = vec![id_bytes(&f.row)]),
        "outside P_s",
    );
    // Item 3: an evaluation entry is no baseline.
    let eval = |i: &mut BenchmarkInput| {
        let reg = bench_registry(&f.base, [0; 32]);
        let (rec, _) = xynthex_registry::training2::AnyTraining::from_file(
            &fs::read(reg.training_dir(&f.row).join(TRAINING)).unwrap(),
        )
        .unwrap();
        let ep = rec
            .episodes()
            .iter()
            .find(|e| e.role == EvalRole::Control)
            .unwrap();
        i.rows[0].baselines[0].1[0] = (ep.seed, ep.entry_id);
    };
    assert!(matches!(bench_refusal(eval), BenchError::Entry(_)));
    // Item 4: another scenario, account set, step_ns or mode.
    for (name, id) in &f.odd {
        let e = bench_refusal(|i| i.rows[0].baselines[0].1[0].1 = *id);
        match e {
            BenchError::Shared(m) => assert!(!m.is_empty(), "{name}: {m}"),
            e => panic!("{name}: {e}"),
        }
    }
}

/// 12.5 items 5, 6 and 8, and 12.6: a recorded value that does not
/// recompute fails; a stored entry missing or altered fails under the
/// store only.
#[test]
fn a_recorded_value_that_does_not_recompute_fails() {
    let s = Scratch::new("bench-forge");
    let reg = bench_copy(&s);
    let rec = the_record(&reg);
    let recompute = |r: &BenchmarkRecord| {
        let id = forge(&reg, r);
        let e = reg.check_benchmark(&id).unwrap_err();
        fs::remove_dir_all(reg.benchmark_dir(&id)).unwrap();
        e
    };
    let mut r = rec.clone();
    r.rows[0].tuning[0].2 = 1;
    assert!(matches!(recompute(&r), BenchError::Recompute(m) if m.contains("chosen point")));
    let mut r = rec.clone();
    r.rows[0].figures.s += 1;
    assert!(matches!(recompute(&r), BenchError::Recompute(m) if m.contains("figures")));
    let mut r = rec.clone();
    r.rows[0].baselines[1].1[0].2 += Decimal::new(1, 6);
    assert!(matches!(recompute(&r), BenchError::Recompute(_)));
    let mut r = rec.clone();
    r.table_hash[0] ^= 1;
    assert!(matches!(recompute(&r), BenchError::Recompute(_)));
    let mut r = rec.clone();
    r.store_root[0] ^= 1;
    assert!(matches!(recompute(&r), BenchError::Recompute(m) if m.contains("store_root")));
    let mut r = rec.clone();
    r.store.pop();
    r.store_root = xynthex_registry::bench::store_root(&r.store).unwrap();
    assert!(matches!(recompute(&r), BenchError::Recompute(m) if m.contains("store ids")));
    // A stored tuning entry, altered then missing.
    let f = bench_fixture();
    let tid = hex(&f.input.rows[0].tuning[0].1[2][0].1);
    let dir = reg.stored_dir(&tid).unwrap();
    let mut record = EntryRecord::from_file(&fs::read(dir.join("entry.xm")).unwrap()).unwrap();
    let keep = fs::read(dir.join("entry.xm")).unwrap();
    record.git_commit = "f".repeat(40);
    fs::write(dir.join("entry.xm"), record.to_file().unwrap()).unwrap();
    assert!(matches!(
        reg.check_benchmark(&f.benchmark).unwrap_err(),
        BenchError::Store(_)
    ));
    fs::write(dir.join("entry.xm"), keep).unwrap();
    reg.check_benchmark(&f.benchmark).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    assert!(matches!(
        reg.check_benchmark(&f.benchmark).unwrap_err(),
        BenchError::Vacuity(m) if m.contains("nowhere")
    ));
    // Without the store, the stored entries are unchecked.
    let plain = bench_hooks(Registry::new(s.join("registry")), bench_registry_hash());
    plain.check_benchmark(&f.benchmark).unwrap();
}

/// 12.7: the benchmark line rules of `gate.txt`.
#[test]
fn the_gate_lines_with_a_benchmark() {
    let s = Scratch::new("bench-gate");
    let reg = bench_copy(&s);
    let f = bench_fixture();
    let gate = reg.root().join("gate.txt");
    let lines = fs::read_to_string(&gate).unwrap();
    let write = |extra: &[String], drop: &str| {
        let mut v: Vec<String> = lines
            .lines()
            .filter(|l| !l.contains(drop) || drop.is_empty())
            .map(str::to_owned)
            .chain(extra.iter().cloned())
            .collect();
        v.sort();
        fs::write(&gate, format!("{}\n", v.join("\n"))).unwrap();
    };
    reg.verify_gate_verdicts(&[], false).unwrap();
    // A second benchmark line.
    write(&[format!("benchmark {}", "1".repeat(64))], "");
    let e = reg.verify_gate_verdicts(&[], false).unwrap_err();
    assert!(e.reason.contains("two benchmark lines"), "{e}");
    // A training line of a format 2 record the benchmark does not name.
    write(&[format!("training {}", f.bad_feedback)], "");
    let e = reg.verify_gate_verdicts(&[], false).unwrap_err();
    assert!(e.reason.contains("does not name"), "{e}");
    // The feedback line missing.
    write(&[], &f.feedback);
    let e = reg.verify_gate_verdicts(&[], false).unwrap_err();
    assert!(e.reason.contains("no training line"), "{e}");
    write(&[], "");
    reg.verify_gate_verdicts(&[], false).unwrap();
}

/// 12.4: `retire` refuses a record with `bench` and what a benchmark
/// record lists, and retires a benchmark record outside the gate alone.
#[test]
fn retire_and_the_benchmark() {
    let s = Scratch::new("bench-retire");
    let reg = bench_copy(&s);
    let f = bench_fixture();
    assert!(matches!(
        reg.retire(&f.row).unwrap_err(),
        RetireError::Gate(_) | RetireError::Bench(_)
    ));
    let baseline = hex(&f.input.rows[0].baselines[1].1[0].1);
    assert!(matches!(
        reg.retire(&baseline).unwrap_err(),
        RetireError::Gate(_) | RetireError::ListedByBenchmark(..)
    ));
    // Out of the gate: the record with bench is still refused; the
    // benchmark record retires alone.
    fs::write(reg.root().join("gate.txt"), b"").unwrap();
    assert!(matches!(
        reg.retire(&f.row).unwrap_err(),
        RetireError::ListedByBenchmark(..) | RetireError::Bench(_)
    ));
    assert!(matches!(
        reg.retire(&baseline).unwrap_err(),
        RetireError::ListedByBenchmark(..)
    ));
    assert_eq!(reg.retire(&f.benchmark).unwrap(), vec![f.benchmark.clone()]);
    assert!(!reg.benchmark_dir(&f.benchmark).exists());
    assert!(matches!(
        reg.retire(&f.row).unwrap_err(),
        RetireError::Bench(_)
    ));
    reg.verify(&[], false).unwrap();
}

/// 12.1 and 12.5 item 2: the training seed of rule 2, the accounting of
/// training episodes, and a format 2 record listing a full entry.
#[test]
fn add_training_2_refusals() {
    let f = bench_fixture();
    let reg = bench_registry(&f.base, bench_registry_hash());
    let (rec, _) = xynthex_registry::training2::AnyTraining::from_file(
        &fs::read(reg.training_dir(&f.row).join(TRAINING)).unwrap(),
    )
    .unwrap();
    let r = rec.v2().unwrap();
    let input = TrainingInput2 {
        block: r.training_block.clone(),
        policy_before: r.policy_before,
        policy_after: r.policy_after,
        episodes: r.episodes.clone(),
        aborted_unsealed: r.aborted_unsealed,
    };
    let refuse = |alter: &dyn Fn(&mut TrainingInput2)| {
        let mut i = input.clone();
        alter(&mut i);
        let s = Scratch::new(&format!("t2-{}", rand_tag()));
        fs::write(s.join(TRAINING_INPUT_2), i.to_file().unwrap()).unwrap();
        reg.add_training(&s.0).unwrap_err()
    };
    // A training seed that is not its (instance, episode_index) seed.
    let e = refuse(&|i| {
        let ep = i
            .episodes
            .iter_mut()
            .find(|e| e.role == EvalRole::Training)
            .unwrap();
        ep.seed += 1;
    });
    assert!(matches!(e, TrainingError::Seeds(_)), "{e}");
    // A missing training episode with no aborted_unsealed.
    let e = refuse(&|i| {
        let k = i
            .episodes
            .iter()
            .position(|e| e.role == EvalRole::Training)
            .unwrap();
        i.episodes.remove(k);
    });
    assert!(matches!(e, TrainingError::Counts(_)), "{e}");
    // A U_s seed among the training seeds.
    let e = refuse(&|i| {
        let s = i.block.training_seeds()[0].0;
        i.block.bench.as_mut().unwrap().tuning_seeds[0] = s;
    });
    assert!(matches!(e, TrainingError::Seeds(_)), "{e}");
    // A block field out of range.
    let e = refuse(&|i| i.block.trainer = "x".to_owned());
    assert!(matches!(e, TrainingError::BadRecord(m) if m.contains("trainer")));
    // The record itself reads back with its id.
    let (file, id) = r.to_file().unwrap();
    assert_eq!(hex(&id), f.row);
    assert_eq!(
        fs::read(reg.training_dir(&f.row).join(TRAINING)).unwrap(),
        file
    );
    // nu = 0 in format 2: every evaluation silent, a negative result
    // that verifies (XM6-11).
    let s = Scratch::new("t2-flat");
    let reg2 = bench_copy(&s);
    fs::create_dir_all(s.join("runs")).unwrap();
    let mut b = r.training_block.clone();
    b.pool_seed = 5_000;
    b.eval_seeds = (5_100..5_110).collect();
    b.noise_seeds = (5_200..5_210).collect();
    if let Some(x) = b.bench.as_mut() {
        x.tuning_seeds = vec![5_300];
    }
    b.n_act = 0;
    b.n_fill = 0;
    let id = bench_training(&reg2, &s.0, &b, false, false, &|_| Act::Silent);
    let (any, _) = xynthex_registry::training2::AnyTraining::from_file(
        &fs::read(reg2.training_dir(&id).join(TRAINING)).unwrap(),
    )
    .unwrap();
    let flat = any.v2().unwrap();
    assert_eq!(flat.scores.nu, Decimal::ZERO);
    assert!(!flat.scores.passed, "{:?}", flat.scores);
    reg2.verify(&[], false).unwrap();
    let _ = (point_hash, &f.block);
}

/// 12.3: a tapeless entry of tier `SamePlatform`, or without a benchmark
/// group, is refused; a benchmark group needs the tapeless form; role
/// Tuning from a lockstep group is refused.
#[test]
fn tapeless_refusals() {
    let s = Scratch::new("tapeless");
    let reg = registry(&s);
    let b = sample_block();
    let none = b.bench.as_ref().unwrap().roster[0].clone();
    let d = s.join("same");
    bench_baseline(&d, &in_process(5), group(&b, EvalRole::Baseline, &none, 0));
    rewrite(&d, |m| m.run.tier = Tier::SamePlatform);
    assert!(matches!(
        reg.add_with(&d, false, Form::Tapeless, &clean())
            .unwrap_err(),
        AddError::Form {
            form: "tapeless",
            ..
        }
    ));
    let d = s.join("full");
    bench_baseline(&d, &in_process(5), group(&b, EvalRole::Baseline, &none, 0));
    assert!(matches!(
        reg.add_as(&d, false, &clean()).unwrap_err(),
        AddError::Form { form: "full", .. }
    ));
    let id = id_of(&reg.add_with(&d, false, Form::Tapeless, &clean()).unwrap());
    assert_eq!(
        listing(&reg.entry_dir(&id)),
        [
            "entry.xm",
            "executions.txt",
            "manifest.json",
            "manifest.xm",
            "summary.xr"
        ]
    );
    reg.verify(&[], false).unwrap();
    let r = reg.reproduce_as(&Selection::default(), &clean()).unwrap();
    assert!(r.ok(), "{r:?}");
    let t = s.join("episode-tuning");
    bench_episode(
        &t,
        false,
        false,
        EvalRole::Tuning,
        BEFORE,
        9,
        [1; 32],
        Act::Silent,
    );
    assert!(matches!(
        reg.add_with(&t, false, Form::Episode, &clean())
            .unwrap_err(),
        AddError::Form { .. }
    ));
}

/// 12.5 (R1): without the scenario bindings, `add-benchmark` fails closed.
#[test]
fn add_benchmark_fails_closed_without_bindings() {
    let f = bench_fixture();
    let reg = Registry::new(f.base.join("registry"))
        .with_store(f.base.join("store"))
        .with_gate_scenarios(BTreeMap::from([(ROW.to_owned(), bench_registry_hash())]))
        .with_min_e_s(10)
        .with_bench_slots(1);
    let s = Scratch::new("bench-unbound");
    fs::write(s.join(BENCHMARK_INPUT), f.input.to_file().unwrap()).unwrap();
    match reg.add_benchmark(&s.0).unwrap_err() {
        BenchError::Shape(m) => assert!(m.contains("binding not available"), "{m}"),
        e => panic!("{e}"),
    }
    // A = 1 is the test hook's; the production bound is 2.
    let two = bench_hooks(
        Registry::new(f.base.join("registry")).with_store(f.base.join("store")),
        bench_registry_hash(),
    )
    .with_bench_slots(2);
    match two.add_benchmark(&s.0).unwrap_err() {
        BenchError::Shape(m) => assert!(m.contains("A = 1"), "{m}"),
        e => panic!("{e}"),
    }
}

/// 12.5 (R4): two training records with a `bench` of one scenario name
/// fail `verify --gate`.
#[test]
fn two_bench_records_of_one_scenario_fail() {
    let s = Scratch::new("bench-two");
    let reg = bench_copy(&s);
    let f = bench_fixture();
    let (rec, _) = xynthex_registry::training2::AnyTraining::from_file(
        &fs::read(reg.training_dir(&f.row).join(TRAINING)).unwrap(),
    )
    .unwrap();
    let mut r = rec.v2().unwrap().clone();
    r.scores.passed = !r.scores.passed;
    let (file, id) = r.to_file().unwrap();
    let dir = reg.training_dir(&hex(&id));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(TRAINING), file).unwrap();
    let e = reg.verify_gate_verdicts(&[], false).unwrap_err();
    assert!(e.reason.contains("both benchmark rows of `row`"), "{e}");
}

/// 12.3 (R4): a tapeless entry whose summary is another run's, its
/// hashes rewritten, passes `verify` and fails `reproduce`.
#[test]
fn a_swapped_tapeless_summary_fails_reproduce() {
    let s = Scratch::new("bench-swap");
    let reg = bench_copy(&s);
    let f = bench_fixture();
    // The fixture's baselines do not trade, so their summaries are equal:
    // take a control evaluation's, which holds the slot account's frame.
    let a = hex(&f.input.rows[0].baselines[1].1[0].1);
    let (rec, _) = xynthex_registry::training2::AnyTraining::from_file(
        &fs::read(reg.training_dir(&f.row).join(TRAINING)).unwrap(),
    )
    .unwrap();
    let control = rec
        .episodes()
        .iter()
        .find(|e| e.role == EvalRole::Control)
        .unwrap();
    let other = fs::read(reg.entry_dir(&hex(&control.entry_id)).join("summary.xr")).unwrap();
    let path = reg.entry_dir(&a).join("summary.xr");
    assert_ne!(fs::read(&path).unwrap(), other);
    fs::write(&path, &other).unwrap();
    rehash_files(&reg, &a);
    reg.verify(std::slice::from_ref(&a), false).unwrap();
    let sel = Selection {
        ids: vec![a],
        ..Selection::default()
    };
    let r = reg.reproduce_as(&sel, &clean()).unwrap();
    assert_eq!(r.failed.len(), 1, "{r:?}");
    assert!(r.failed[0].1.starts_with("summary"), "{r:?}");
}

/// XM6-22: an R-FULL lockstep episode (hash only,
/// controlled agents from id 41 on their own accounts) adds with
/// `--form episode`, verifies and reproduces from its tape.
/// Release gate (`make gate`): about 5 min in debug.
#[test]
#[ignore = "release gate: make gate"]
fn an_rfull_lockstep_episode_adds_as_an_episode() {
    use std::num::NonZeroU64;
    use xynthex_core::orders::{OrderKind, Side};
    use xynthex_driver::agent::AgentCommand;
    use xynthex_driver::lockstep::Step;
    use xynthex_scenarios::lockstep_rfull::{LockstepRFull, LockstepRFullRun};
    use xynthex_scenarios::rfull::{CONTROLLED_FIRST, PERP, RFullConfig, RFullControlled};
    use xynthex_scenarios::run_files::write_rfull_lockstep_run;
    use xynthex_tape::manifest::LockstepEnd;
    use xynthex_types::Lots;

    let s = Scratch::new("rfull-episode");
    let reg = registry(&s);
    let mut base = RFullConfig::seconds(7, 6);
    base.controlled = Some(RFullControlled {
        count: 2,
        kind: "test-controller".to_owned(),
        crate_name: "xynthex-registry".to_owned(),
        version: "0.1.0".to_owned(),
        think: SimDuration(0),
        step: SimDuration::from_millis(1_000).unwrap(),
        decision_offset: xynthex_scenarios::rfull::LIBRARY_DECISION_OFFSET,
    });
    let ls = LockstepRFull {
        base,
        max_commands: NonZeroU64::new(4).unwrap(),
    };
    let mut live = LockstepRFullRun::start(&ls, 7).unwrap();
    for _ in 0..3 {
        let Step::Decision(d) = live.run_until_decision().unwrap() else {
            panic!("ended early");
        };
        let actions = d
            .agents
            .iter()
            .map(|(a, ds)| {
                let side = if a.0 % 2 == 1 { Side::Buy } else { Side::Sell };
                let buy = AgentCommand::New {
                    instrument: PERP,
                    side,
                    qty: Lots(1),
                    kind: OrderKind::Market,
                    cl_ord_id: None,
                };
                (*a, vec![(ds.len() - 1, vec![buy])])
            })
            .collect();
        live.submit(&actions).unwrap();
    }
    let results = live.end(LockstepEnd::Truncated).unwrap();
    let dir = s.join("rfull-episode-run");
    write_rfull_lockstep_run(
        &dir,
        &ls.config(7),
        live.tape(),
        Lockstep {
            max_commands: 4,
            role: EvalRole::Training,
            training_ref: Some([9; 32]),
            agents: SortedVec::new(vec![
                (CONTROLLED_FIRST, [3; 32]),
                (CONTROLLED_FIRST + 1, [3; 32]),
            ])
            .unwrap(),
        },
        results.lockstep.clone(),
        &[],
        results.run.end,
        fp(),
    )
    .unwrap();
    rewrite(&dir, |m| {
        m.build.git_commit = COMMIT.to_owned();
        m.build.dirty = false;
    });
    let id = id_of(&reg.add_with(&dir, false, Form::Episode, &clean()).unwrap());
    let record = record_of(&reg, &id);
    assert_eq!(
        (record.format, record.form),
        (ENTRY_FORMAT_2, Form::Episode)
    );
    assert!(!listing(&reg.entry_dir(&id)).contains(&"outputs.xt".to_owned()));
    reg.verify(&[], false).unwrap();
    let report = reg.reproduce_as(&Selection::default(), &clean()).unwrap();
    assert!(report.ok() && report.reproduced.len() == 1, "{report:?}");
}

/// XM6-28: concurrent `add`s on one registry (eight threads, each its own
/// run) all land, the index lists every entry and `verify` passes: the
/// write lock serializes them, so no add removes another's staged files.
#[test]
fn concurrent_adds_on_one_registry() {
    let s = Scratch::new("concurrent");
    let reg = registry(&s);
    let dirs: Vec<PathBuf> = (0..8u8)
        .map(|k| {
            let d = run_dir(&s.join(&format!("run{k}")));
            lockstep(&d, EvalRole::Control, k + 1);
            d
        })
        .collect();
    let ids: Vec<String> = std::thread::scope(|sc| {
        let hs: Vec<_> = dirs
            .iter()
            .map(|d| {
                let reg = &reg;
                sc.spawn(move || id_of(&reg.add_as(d, false, &clean()).expect("adds")))
            })
            .collect();
        hs.into_iter().map(|h| h.join().expect("join")).collect()
    });
    let unique: std::collections::BTreeSet<&String> = ids.iter().collect();
    assert_eq!(unique.len(), 8, "eight entries");
    let index = fs::read_to_string(reg.root().join("index.txt")).unwrap();
    for id in &ids {
        assert!(index.contains(id.as_str()), "{id} in the index");
    }
    reg.verify(&[], false).unwrap();
}

/// XM6-28: two registries sharing one content store. Concurrent
/// `add --store` calls from both (four threads each) all land and both
/// verify: the store's `.lock`, taken after each registry's own, keeps
/// one add from clearing the store's `.staging/` under the other.
#[test]
fn concurrent_stored_adds_from_two_registries() {
    let s = Scratch::new("concurrent-store");
    let store = s.join("store");
    let a = registry(&s).with_store(&store);
    let b = Registry::new(s.join("other")).with_store(&store);
    b.init().unwrap();
    let dirs: Vec<PathBuf> = (0..8u8)
        .map(|k| {
            let d = run_dir(&s.join(&format!("run{k}")));
            lockstep(&d, EvalRole::Control, k + 1);
            d
        })
        .collect();
    let ids: Vec<String> = std::thread::scope(|sc| {
        let hs: Vec<_> = dirs
            .iter()
            .enumerate()
            .map(|(k, d)| {
                let reg = if k % 2 == 0 { &a } else { &b };
                sc.spawn(move || id_of(&reg.add_as(d, true, &clean()).expect("adds")))
            })
            .collect();
        hs.into_iter().map(|h| h.join().expect("join")).collect()
    });
    for id in &ids {
        assert!(store.join("entries").join(id).exists(), "{id} stored");
    }
    assert!(store.join(".lock").exists());
    a.verify(&[], false).unwrap();
    b.verify(&[], false).unwrap();
}

/// XM6-28: `repair` on one registry racing `add --store` on another that
/// shares the store. The add writes its blobs before it renames its
/// entry into place; without the store's lock, the repair's blob prune
/// (and its removal of the store's `.staging/`) would take them. Every
/// add lands and the store verifies.
#[test]
fn repair_does_not_prune_a_concurrent_stored_add() {
    let s = Scratch::new("repair-race");
    let store = s.join("store");
    let a = registry(&s).with_store(&store);
    let b = Registry::new(s.join("other")).with_store(&store);
    b.init().unwrap();
    let dirs: Vec<PathBuf> = (0..6u8)
        .map(|k| {
            let d = run_dir(&s.join(&format!("run{k}")));
            lockstep(&d, EvalRole::Control, k + 1);
            d
        })
        .collect();
    let done = std::sync::atomic::AtomicBool::new(false);
    let ids: Vec<String> = std::thread::scope(|sc| {
        let repairs = sc.spawn(|| {
            let mut n = 0u32;
            loop {
                b.repair().expect("repairs");
                n += 1;
                if done.load(std::sync::atomic::Ordering::Acquire) {
                    break n;
                }
            }
        });
        // The adds as results first: a refused add ends the repair loop
        // too, or the scope would wait for it for ever.
        let added: Vec<_> = dirs.iter().map(|d| a.add_as(d, true, &clean())).collect();
        done.store(true, std::sync::atomic::Ordering::Release);
        assert!(repairs.join().expect("join") > 0);
        added
            .into_iter()
            .map(|r| id_of(&r.expect("adds")))
            .collect()
    });
    for id in &ids {
        assert!(store.join("entries").join(id).exists(), "{id} stored");
    }
    a.verify(&[], false).unwrap();
    b.verify(&[], false).unwrap();
}
