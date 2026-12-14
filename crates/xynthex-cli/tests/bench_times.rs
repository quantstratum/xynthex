//! The replay and re simulation times of the benchmark end to end's
//! entries (DES-BENCH 10.3 and 10.4; XM6-17d2): `make bench-times` runs the
//! end to end (xynthex-bench's `e2e`, which leaves its registry and store
//! under the target directory), then this test reproduces each entry form
//! one at a time, as `reproduce` does, and writes the wall time per entry
//! to `bench-times.txt` beside them. Here and not in xynthex-bench, whose
//! lints ban the wall clock.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use xynthex_registry::record::EntryRecord;
use xynthex_registry::{Registry, RunningBuild, Selection};
use xynthex_scenarios::run_files::{fingerprint_input, running_build};

/// The commit the end to end stamps on its entries: the same constant as
/// `COMMIT` of xynthex-bench's `tests/e2e.rs`, which this must match.
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn ids_by_form(base: &Path) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Ok(dirs) = std::fs::read_dir(base.join("entries")) else {
        return out;
    };
    for e in dirs {
        let dir = e.expect("entry").path();
        let Ok(bytes) = std::fs::read(dir.join("entry.xm")) else {
            continue;
        };
        let rec = EntryRecord::from_file(&bytes).expect("entry.xm");
        let id = dir.file_name().expect("id").to_string_lossy().into_owned();
        out.entry(format!("{:?}", rec.form)).or_default().push(id);
    }
    for v in out.values_mut() {
        v.sort();
    }
    out
}

#[test]
#[ignore = "after the end to end: make bench-times"]
fn bench_times() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-e2e");
    let reg = Registry::new(root.join("registry")).with_store(root.join("store"));
    let fingerprint = fingerprint_input();
    let mut build = running_build(&fingerprint);
    let mut text = format!(
        "host {} commit {}{}\n",
        build.target_triple,
        build.git_commit,
        if build.dirty { " (dirty)" } else { "" }
    );
    build.git_commit = COMMIT.to_owned();
    build.dirty = false;
    let running = RunningBuild { fingerprint, build };
    let mut forms = 0;
    for (place, base) in [
        ("store", root.join("store")),
        ("registry", root.join("registry")),
    ] {
        for (form, ids) in ids_by_form(&base) {
            forms += 1;
            let sel = Selection {
                ids: ids.clone(),
                gate: false,
                commit: None,
            };
            let t = std::time::Instant::now();
            let report = reg.reproduce_as(&sel, &running).expect("reproduce");
            let secs = t.elapsed().as_secs_f64();
            assert!(
                report.failed.is_empty() && report.diverged.is_empty(),
                "{place} {form}: {report:?}"
            );
            assert_eq!(report.reproduced.len(), ids.len(), "{place} {form}");
            let _ = writeln!(
                text,
                "{place} {form}: {} entries reproduced in {secs:.1} s, {:.3} s each",
                ids.len(),
                secs / ids.len().max(1) as f64
            );
        }
    }
    assert!(
        forms > 0,
        "no entries under {}: run make bench-e2e first",
        root.display()
    );
    print!("{text}");
    std::fs::write(root.join("bench-times.txt"), text).expect("times");
}
