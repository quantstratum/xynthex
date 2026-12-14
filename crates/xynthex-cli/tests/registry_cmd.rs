//! `xynthex registry` (`docs/design/registry.md` 4; XM5-09): the command
//! reaches `xynthex-registry`. The library tests (`xynthex-registry`
//! `tests/registry.rs`) cover the checks; here, what does not depend on
//! whether this build is clean.

use std::fs;
use std::process::{Command, Output};

#[path = "support/mod.rs"]
mod support;

fn xynthex(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xynthex"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn registry_commands() {
    let dir = support::RunDir::new("registry-cmd");
    fs::create_dir_all(&*dir).unwrap();
    let root = dir.join("registry");
    let r = root.to_str().unwrap();
    assert_eq!(
        xynthex(&["registry", "init", "--registry", r])
            .status
            .code(),
        Some(0)
    );
    // A second init is refused.
    assert_eq!(
        xynthex(&["registry", "init", "--registry", r])
            .status
            .code(),
        Some(1)
    );
    let out = xynthex(&["registry", "verify", "--registry", r]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "verify ok: 0 entries, 0 stored"
    );
    // An empty gate list fails (section 8), and so does `gate-ids`.
    let out = xynthex(&["registry", "gate-ids", "--registry", r]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert_eq!(
        xynthex(&["registry", "verify", "--gate", "--registry", r])
            .status
            .code(),
        Some(1)
    );
    // An empty registry reproduces, unless this build is dirty, which
    // `reproduce` refuses (section 6).
    let out = xynthex(&["registry", "reproduce", "--registry", r]);
    let dirty = String::from_utf8_lossy(&out.stderr).contains("dirty");
    assert_eq!(
        out.status.code(),
        Some(if dirty { 1 } else { 0 }),
        "{out:?}"
    );
    // A directory that is no run is refused, and nothing is written.
    let empty = dir.join("not-a-run");
    fs::create_dir_all(&empty).unwrap();
    let out = xynthex(&["registry", "add", empty.to_str().unwrap(), "--registry", r]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("registry add refused: format"));
    // A flipped byte in FORMAT fails verify.
    fs::write(root.join("FORMAT"), "xynthex-registry/2\n").unwrap();
    assert_eq!(
        xynthex(&["registry", "verify", "--registry", r])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(xynthex(&["registry", "bogus"]).status.code(), Some(2));
    // An unknown option is bad usage, not an id.
    assert_eq!(
        xynthex(&["registry", "reproduce", "--frobnicate", "--registry", r])
            .status
            .code(),
        Some(2)
    );
    fs::write(root.join("FORMAT"), "xynthex-registry/1\n").unwrap();
    // An id that names no entry, and an empty --commit selection.
    assert_eq!(
        xynthex(&["registry", "reproduce", &"0".repeat(16), "--registry", r])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        xynthex(&[
            "registry",
            "reproduce",
            "--commit",
            &"a".repeat(40),
            "--registry",
            r
        ])
        .status
        .code(),
        Some(1)
    );
    assert_eq!(
        xynthex(&["registry", "repair", "--registry", r])
            .status
            .code(),
        Some(0)
    );
}

/// XM5-09b: `add-training` and `retire` reach the library and refuse what
/// is not there; nothing is written.
#[test]
fn training_and_retire_commands() {
    let dir = support::RunDir::new("registry-cmd-09b");
    fs::create_dir_all(&*dir).unwrap();
    let root = dir.join("registry");
    let r = root.to_str().unwrap();
    assert_eq!(
        xynthex(&["registry", "init", "--registry", r])
            .status
            .code(),
        Some(0)
    );
    let none = dir.join("none");
    let out = xynthex(&[
        "registry",
        "add-training",
        none.to_str().unwrap(),
        "--registry",
        r,
    ]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("bad record"));
    let out = xynthex(&["registry", "retire", &"ab".repeat(32), "--registry", r]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let out = xynthex(&["registry", "retire", "short", "--registry", r]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(
        xynthex(&["registry", "verify", "--registry", r])
            .status
            .code(),
        Some(0)
    );
}

/// The registry's seed rule is `xynthex-rl`'s (ADR 0016 section 3):
/// `xynthex-registry` does not depend on `xynthex-rl` (registry.md 9).
#[test]
fn the_seed_rule_is_the_environment_s() {
    assert_eq!(
        xynthex_registry::training::EPISODE_DOMAIN,
        xynthex_rl::environment::EPISODE
    );
    for (seed, k) in [(0, 0), (7, 1), (u64::MAX, 41)] {
        assert_eq!(
            xynthex_registry::training::episode_seed(seed, k),
            xynthex_rl::environment::episode_seed(seed, k)
        );
    }
}

/// `xynthex record` (XM5-18): a library scenario is recorded as a sealed
/// run directory that replays to its output hash; an unknown name and a
/// bad training usage are bad usage.
#[test]
fn record_commands() {
    let base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("record-cmd-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let dir = base.join("liquidity-withdrawal");
    let out = xynthex(&[
        "record",
        "scenario",
        "liquidity-withdrawal",
        dir.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let output = text.split(" output hash ").nth(1).unwrap();
    let output = output.split(' ').next().unwrap();
    let out = xynthex(&["replay", dir.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let replay = String::from_utf8(out.stdout).unwrap();
    assert!(replay.contains(output), "{replay}");
    let unknown = xynthex(&[
        "record",
        "scenario",
        "no-such",
        base.join("x").to_str().unwrap(),
    ]);
    assert_eq!(unknown.status.code(), Some(2));
    let bad = xynthex(&["record", "training", "--registry"]);
    assert_eq!(bad.status.code(), Some(2));
    let _ = fs::remove_dir_all(&base);
}

/// XM6-28: two `xynthex registry add` processes on one registry at once
/// both land and `verify` passes: the write lock serializes processes,
/// not only threads. A dirty build refuses both adds (4.1 step 4), after
/// the lock, so there the test checks only that nothing is torn.
#[test]
fn two_processes_add_at_once() {
    let base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("two-adds-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let runs: Vec<String> = ["liquidity-withdrawal", "jump-crash"]
        .iter()
        .map(|name| {
            let dir = base.join(name);
            let out = xynthex(&["record", "scenario", name, dir.to_str().unwrap()]);
            assert!(out.status.success(), "{out:?}");
            dir.to_str().unwrap().to_owned()
        })
        .collect();
    let root = base.join("registry");
    let r = root.to_str().unwrap();
    assert!(
        xynthex(&["registry", "init", "--registry", r])
            .status
            .success()
    );
    let children: Vec<_> = runs
        .iter()
        .map(|dir| {
            Command::new(env!("CARGO_BIN_EXE_xynthex"))
                .args(["registry", "add", dir, "--registry", r])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let outs: Vec<Output> = children
        .into_iter()
        .map(|c| c.wait_with_output().unwrap())
        .collect();
    let dirty = outs
        .iter()
        .any(|o| String::from_utf8_lossy(&o.stderr).contains("dirty"));
    for out in &outs {
        assert_eq!(
            out.status.code(),
            Some(if dirty { 1 } else { 0 }),
            "{out:?}"
        );
    }
    let out = xynthex(&["registry", "verify", "--registry", r]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let want = if dirty { 0 } else { 2 };
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("verify ok: {want} entries, 0 stored")
    );
    let _ = fs::remove_dir_all(&base);
}
