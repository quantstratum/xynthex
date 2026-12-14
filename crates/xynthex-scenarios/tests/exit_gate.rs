//! X-M3 exit gate items 6 and 7 (plan section 6; XM3-20d) as report checks
//! on the repository: the measurement itself is the CORE 14 method on idle
//! hosts (ADR 0018, which supersedes ADR 0007, `bench/results/`, the
//! nightly of XM3-21), not a CI run.

use std::path::Path;

fn repo(path: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path),
    )
    .unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Item 6, a consistency check of ADR 0018, not a measurement: ADR 0018
/// fixes N = 0.5 from the B4 median it records on the slower reference
/// machine (x86_64, `linux-ref`, 1.444 at `7e02fef` on 2026-11-19; the M4
/// gave 2.882 on 2026-11-21), and the N = 0.5 band requires that median
/// to be at least 1.0 (CORE 14, ADR 0018 section 6, X-M6 plan section 6
/// item 4). ADR 0007 (N = 0.2, accepted by the owner on 2026-11-12) stays
/// as the history and must say it is superseded; vision section 8 must
/// state N = 0.5 on the basis of ADR 0018.
#[test]
fn item_6_the_slower_machines_b4_median_meets_n() {
    let adr = repo("docs/adr/0007-performance-target.md");
    assert!(adr.contains("**N = 0.2 simulated seconds per wall second**"));
    assert!(adr.contains("The x86_64 host is the slower one"));
    assert!(adr.contains("Status: accepted (owner, 2026-11-12"));
    assert!(!adr.contains("Status: proposed"));
    // XM6-16: ADR 0018 supersedes ADR 0007 with N = 0.5 from the B4
    // median on the merged XM6-15 code; ADR 0007 keeps the N = 0.2 history.
    assert!(adr.contains("**Superseded by ADR 0018 on 2026-11-19 (XM6-16).**"));
    let adr18 = repo("docs/adr/0018-admission-aggregates.md");
    assert!(adr18.contains("N = 0.5."));
    let row18 = adr18
        .lines()
        .find(|l| l.starts_with("| `linux-ref`, "))
        .expect("the XM6-16 B4 row of the slower machine");
    let median18: f64 = row18
        .split('|')
        .nth(4)
        .and_then(|c| c.split_whitespace().next())
        .and_then(|m| m.parse().ok())
        .expect("a median");
    assert!(
        median18 >= 1.0,
        "x86_64 full B4 median {median18} below 1.0, the N = 0.5 band"
    );
    assert!(adr18.contains("Status: accepted"));
    assert!(!adr18.contains("Status: proposed"));
    let vision = repo("docs/plan/vision.md");
    assert!(vision.contains("target of at least N = 0.5 simulated"));
    assert!(vision.contains("Basis: ADR 0018, which supersedes ADR 0007"));
    assert!(!vision.contains("Proposed amendment (XM3-19"));
    let row = adr
        .lines()
        .find(|l| l.starts_with("| x86_64 | "))
        .expect("the full B4 row of the slower machine");
    let median: f64 = row
        .split('|')
        .nth(2)
        .and_then(|c| c.split_whitespace().next())
        .and_then(|m| m.parse().ok())
        .expect("a median");
    assert!(
        median >= 0.2,
        "x86_64 full B4 median {median} below N = 0.2"
    );
}

/// Item 7: every package of `Cargo.lock` outside the workspace is a
/// crates.io release (no git or path source), and margin-rs is a release
/// with the scenario rule and the plan (0.3.1 or later).
#[test]
fn item_7_released_dependencies_only() {
    let lock = repo("Cargo.lock");
    let mut packages = 0;
    for block in lock.split("[[package]]").skip(1) {
        let field = |k: &str| {
            block
                .lines()
                .find_map(|l| l.strip_prefix(&format!("{k} = \"")))
                .map(|v| v.trim_end_matches('"').to_owned())
        };
        let name = field("name").expect("a name");
        packages += 1;
        match field("source") {
            None => assert!(name.starts_with("xynthex"), "{name} has no source"),
            Some(source) => assert!(
                source.starts_with("registry+https://github.com/rust-lang/crates.io-index"),
                "{name} comes from {source}"
            ),
        }
        if name == "margin-rs" {
            let version = field("version").unwrap();
            let parts: Vec<u32> = version.split('.').map(|p| p.parse().unwrap()).collect();
            assert!(
                parts >= vec![0, 3, 1],
                "margin-rs {version} predates the rule"
            );
        }
    }
    assert!(packages > 100);
}
