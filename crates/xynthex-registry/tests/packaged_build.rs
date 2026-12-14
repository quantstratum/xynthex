//! `registry add` and the origin of the running build
//! (`docs/design/registry.md` 4.1 step 4; CORE 10.2 "Build outside git"),
//! with the values this build really records, not stubbed ones: built from
//! an unpacked `.crate`, the add is refused as `PackagedRunningBuild`
//! whatever its commit; built in the git workspace, it is accepted.
//!
//! This test reads nothing outside the crate and travels in the `.crate`
//! (XM7-05): `scripts/package-check.sh` runs its packaged branch.

use std::fs;
use std::path::Path;
use xynthex_registry::{AddError, Added, Registry, RunningBuild};
use xynthex_scenarios::rm2::{Rm2Config, run};
use xynthex_scenarios::run_files::{fingerprint_input, running_build, write_run};
use xynthex_tape::manifest::Manifest;
use xynthex_tape::run::MANIFEST;
use xynthex_types::SimDuration;

/// The commit the clean build claims, in the manifest and in the binary.
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

#[test]
fn add_follows_the_origin_of_the_running_build() {
    let base =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("origin-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    // `golden_rm2_tiny`, as in `tests/registry.rs`.
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    let dir = base.join("run");
    write_run(&dir, &cfg, &run(&cfg), fingerprint_input()).unwrap();
    let (mut manifest, _) = Manifest::from_file(&fs::read(dir.join(MANIFEST)).unwrap()).unwrap();
    manifest.build.git_commit = COMMIT.to_owned();
    manifest.build.dirty = false;
    fs::write(dir.join(MANIFEST), manifest.to_file().unwrap().0).unwrap();

    // The real fingerprint: only the commit and the dirty flag are stubbed.
    let fingerprint = fingerprint_input();
    let trees = fingerprint.source_trees.as_slice();
    let packaged = trees.iter().any(|(_, tree)| tree.starts_with("crate-"));
    assert_eq!(
        packaged,
        trees.iter().all(|(_, tree)| tree.starts_with("crate-")),
        "{trees:?}: every core tree is a marker, or none is"
    );
    let mut build = running_build(&fingerprint);
    build.git_commit = COMMIT.to_owned();
    build.dirty = false;
    let reg = Registry::new(base.join("registry"));
    reg.init().unwrap();
    let added = reg.add_as(&dir, false, &RunningBuild { fingerprint, build });
    if packaged {
        assert_eq!(added.unwrap_err(), AddError::PackagedRunningBuild);
        assert!(reg.verify(&[], false).is_ok(), "nothing was written");
    } else {
        assert!(matches!(added, Ok(Added::New { .. })), "{added:?}");
    }
    let _ = fs::remove_dir_all(&base);
}
