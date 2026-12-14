//! Records what the core fingerprint needs (CORE 10.2): the git tree of each
//! core crate, the core set's checksums from `Cargo.lock`, the commit, the
//! dirty flag and the build profile.
//!
//! Two origins (CORE 10.2, "Build outside git"). In the git workspace
//! (`../../Cargo.lock` exists and git knows `crates/xynthex-core` at HEAD)
//! nothing changes. From an unpacked `.crate`, with no work tree: the lock
//! is the package's own `Cargo.lock`, the commit and dirty flag come from
//! `.cargo_vcs_info.json` (`unknown` and dirty without it), and each core
//! tree is the declared marker `crate-<version>`.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

const CORE_CRATES: [&str; 4] = [
    "xynthex-kernels",
    "xynthex-core",
    "xynthex-tape",
    "xynthex-types",
];

/// The core set of CORE 10.2.
const CORE_SET: [&str; 19] = [
    "blake3",
    "chrono",
    "crc32c",
    "expiration_date",
    "financial_types",
    "libm",
    "margin-rs",
    "option-chain-orderbook",
    "option_type",
    "optionstratlib",
    "optionstratlib-core",
    "optionstratlib-math",
    "optionstratlib-pricing",
    "orderbook-rs",
    "positive",
    "pricelevel",
    "rust_decimal",
    "thiserror",
    "uuid",
];

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// `name version checksum` of the core set, one per crate, sorted by name.
fn core_set(lock: &str) -> String {
    let mut out = String::new();
    for name in CORE_SET {
        let marker = format!("name = \"{name}\"\n");
        assert!(
            lock.matches(&marker).count() == 1,
            "{name} is not exactly once in Cargo.lock"
        );
        let start = lock
            .find(&marker)
            .unwrap_or_else(|| panic!("{name} is not in Cargo.lock"));
        let block = lock[start..].split("\n\n").next().unwrap();
        let field = |key: &str| {
            block
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|v| v.strip_prefix(" = \""))
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or_else(|| panic!("{name} has no {key}"))
                .to_owned()
        };
        write!(out, "{name} {} {};", field("version"), field("checksum")).unwrap();
    }
    out
}

/// `.cargo_vcs_info.json` of a packaged crate: `(sha1, dirty)`.
fn vcs_info(manifest: &Path) -> (String, bool) {
    let Ok(text) = std::fs::read_to_string(manifest.join(".cargo_vcs_info.json")) else {
        return ("unknown".to_owned(), true);
    };
    let sha = text
        .split("\"sha1\"")
        .nth(1)
        .and_then(|r| r.split('"').nth(1))
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .unwrap_or("unknown")
        .to_owned();
    let dirty = text.split("\"dirty\"").nth(1).is_some_and(|r| {
        r.trim_start_matches(|c: char| c == ':' || c.is_whitespace())
            .starts_with("true")
    });
    let dirty = dirty || sha == "unknown";
    (sha, dirty)
}

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let manifest = Path::new(&manifest);
    let root = manifest.join("../..");
    let workspace = root.join("Cargo.lock").is_file()
        && git(&root, &["rev-parse", "HEAD:crates/xynthex-core"]).is_some();
    let lock_path = if workspace {
        root.join("Cargo.lock")
    } else {
        manifest.join("Cargo.lock")
    };
    let lock = std::fs::read_to_string(&lock_path).unwrap_or_else(|e| {
        panic!(
            "{}: {e}. xynthex-scenarios builds in its git work tree (git on PATH, \
             crates/xynthex-core at HEAD) or from a packaged .crate with its own \
             Cargo.lock; a source archive without .git is not supported",
            lock_path.display()
        )
    });
    println!("cargo:rerun-if-changed={}", lock_path.display());
    // `running_build` hashes this copy: the path is the same for both origins.
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(Path::new(&out).join("Cargo.lock"), &lock).expect("copy Cargo.lock");
    let (trees, commit, dirty) = if workspace {
        from_git(&root)
    } else {
        from_package(manifest, &lock)
    };
    // The compiler that builds this crate, not the pin: an unpacked
    // `.crate` has no `rust-toolchain.toml`.
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let version = Command::new(&rustc)
        .arg("--version")
        .output()
        .expect("rustc --version");
    let version = String::from_utf8_lossy(&version.stdout);
    let version = version.split_whitespace().nth(1).expect("rustc version");
    println!("cargo:rustc-env=XYNTHEX_RUSTC={version}");
    println!("cargo:rustc-env=XYNTHEX_SOURCE_TREES={trees}");
    println!("cargo:rustc-env=XYNTHEX_CORE_SET={}", core_set(&lock));
    println!("cargo:rustc-env=XYNTHEX_GIT_COMMIT={commit}");
    println!("cargo:rustc-env=XYNTHEX_GIT_DIRTY={dirty}");
    let origin = if workspace { "workspace" } else { "package" };
    println!("cargo:rustc-env=XYNTHEX_BUILD_ORIGIN={origin}");
    for (var, out) in [
        ("PROFILE", "XYNTHEX_PROFILE"),
        ("OPT_LEVEL", "XYNTHEX_OPT_LEVEL"),
    ] {
        println!("cargo:rustc-env={out}={}", std::env::var(var).unwrap());
    }
}

/// The version of `name` in `lock`, which has it exactly once.
fn locked_version(lock: &str, name: &str) -> String {
    let marker = format!("name = \"{name}\"\nversion = \"");
    let rest = lock
        .split(&marker)
        .nth(1)
        .unwrap_or_else(|| panic!("{name} is not in Cargo.lock"));
    rest.split('"').next().unwrap().to_owned()
}

/// A build from an unpacked `.crate`: no git, declared values.
/// Declared, not measured: `registry add` refuses this build (registry.md
/// 4.1 step 4).
fn from_package(manifest: &Path, lock: &str) -> (String, String, bool) {
    let vcs = manifest.join(".cargo_vcs_info.json");
    if vcs.is_file() {
        println!("cargo:rerun-if-changed={}", vcs.display());
    }
    let mut trees = String::new();
    let mut sorted = CORE_CRATES;
    sorted.sort_unstable();
    for name in sorted {
        write!(trees, "{name} crate-{};", locked_version(lock, name)).unwrap();
    }
    let (commit, dirty) = vcs_info(manifest);
    (trees, commit, dirty)
}

/// A build in the git workspace: trees, commit and dirty flag from git.
fn from_git(root: &Path) -> (String, String, bool) {
    for key in ["HEAD", "index"] {
        if let Some(path) = git(root, &["rev-parse", "--git-path", key]) {
            let path = Path::new(&path);
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                root.join(path)
            };
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    let commit = git(root, &["rev-parse", "HEAD"]);
    if let Some(reference) = git(root, &["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git(root, &["rev-parse", "--git-path", &reference])
    {
        let path = Path::new(&path);
        if path.is_absolute() {
            println!("cargo:rerun-if-changed={}", path.display());
        } else {
            println!("cargo:rerun-if-changed={}", root.join(path).display());
        }
    }
    // The dirty flag covers exactly the watched paths: other files, such as
    // docs or the Makefile, cannot change what is built here.
    for path in ["crates", "Cargo.toml"] {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    let status = |paths: &[&str]| {
        let mut args = vec!["status", "--porcelain", "--"];
        args.extend_from_slice(paths);
        !git(root, &args).expect("git status").is_empty()
    };
    let dirty = status(&["crates", "Cargo.toml", "Cargo.lock"]);
    let mut trees = String::new();
    let mut sorted = CORE_CRATES;
    sorted.sort_unstable();
    for name in sorted {
        let dir = format!("crates/{name}");
        // In the git workspace, failing is deliberate: a placeholder would
        // give different sources one fingerprint.
        let tree =
            git(root, &["rev-parse", &format!("HEAD:{dir}")]).expect("git tree of a core crate");
        let changed = status(&[&dir]);
        let mark = if changed { "+dirty" } else { "" };
        write!(trees, "{name} {tree}{mark};").unwrap();
    }
    (trees, commit.expect("git commit"), dirty)
}
