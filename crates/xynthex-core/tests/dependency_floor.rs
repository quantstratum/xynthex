//! The upstream books the core runs on are at least the releases that
//! build them without wall clock or entropy reads (CORE 10.2):
//!
//! - orderbook-rs 0.15.2, where `OrderBook::with_clock_and_namespace` (the
//!   only book constructor the core and OCOB's configured leaves use) no
//!   longer derives and discards a namespace from the wall clock (UP-13);
//! - option-chain-orderbook 0.14.3, which builds a configured leaf with
//!   that constructor and derives node ids from the root (UP-14).
//!
//! The check reads the workspace `Cargo.lock`, the resolution every build
//! of the core uses (`--locked`), with no network and for every platform.
//! It requires one option-chain-orderbook, from crates.io, at or above its
//! floor, and that the orderbook-rs it actually depends on (the lock names
//! it, with its version when several are locked) is the only orderbook-rs
//! in the lock, so the core's linear books use the same one, from
//! crates.io, at or above its floor. Anything else fails with a typed
//! [`FloorError`] that names the cause.

use std::path::Path;

/// The first releases that build books without wall clock reads.
const ORDERBOOK_FLOOR: (u64, u64, u64) = (0, 15, 2);
const OPTION_CHAIN_FLOOR: (u64, u64, u64) = (0, 14, 3);
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const ORDERBOOK: &str = "orderbook-rs";
const OPTION_CHAIN: &str = "option-chain-orderbook";

/// Why a locked upstream book crate does not meet its floor.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FloorError {
    /// The lock file could not be read.
    Unreadable(String),
    /// A `[[package]]` entry lacks its name or version.
    Malformed(&'static str),
    /// That crate is not in the lock.
    Missing(&'static str),
    /// option-chain-orderbook has no orderbook-rs dependency in the lock.
    NoOrderbook,
    /// More than one package of that crate is locked.
    Instances(&'static str, usize),
    /// That crate is not from crates.io (path or git).
    Source(&'static str, String),
    /// Its version is not a plain `MAJOR.MINOR.PATCH` release.
    Unverified(&'static str, String),
    /// Its version is below the floor.
    Below(&'static str, String),
}

/// One `[[package]]` entry of a lock file.
#[derive(Debug, Default)]
struct Package {
    name: String,
    version: String,
    source: Option<String>,
    dependencies: Vec<String>,
}

fn quoted(value: &str) -> Option<String> {
    value
        .trim()
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .map(str::to_owned)
}

/// Parses the `[[package]]` entries of a Cargo lock file (format 3 or 4):
/// `name`, `version`, `source` and the `dependencies` array.
fn parse_lock(text: &str) -> Result<Vec<Package>, FloorError> {
    let mut packages: Vec<Package> = Vec::new();
    let mut in_package = false;
    let mut in_dependencies = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') && !in_dependencies {
            in_package = line == "[[package]]";
            if in_package {
                packages.push(Package::default());
            }
            continue;
        }
        let Some(current) = packages.last_mut().filter(|_| in_package) else {
            continue;
        };
        if in_dependencies {
            if line == "]" {
                in_dependencies = false;
            } else if let Some(dep) = quoted(line.trim_end_matches(',')) {
                current.dependencies.push(dep);
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "name" => current.name = quoted(value).unwrap_or_default(),
            "version" => current.version = quoted(value).unwrap_or_default(),
            "source" => current.source = quoted(value),
            "dependencies" => {
                let value = value.trim();
                if value == "[" {
                    in_dependencies = true;
                } else if let Some(inner) =
                    value.strip_prefix('[').and_then(|v| v.strip_suffix(']'))
                {
                    current
                        .dependencies
                        .extend(inner.split(',').filter_map(quoted));
                }
            }
            _ => {}
        }
    }
    if packages.iter().any(|p| p.name.is_empty()) {
        return Err(FloorError::Malformed("name"));
    }
    if packages.iter().any(|p| p.version.is_empty()) {
        return Err(FloorError::Malformed("version"));
    }
    Ok(packages)
}

/// The checks every floored package passes: the only one of its name, from
/// crates.io, a plain release at or above `floor`. Returns its version.
fn check_package(
    packages: &[Package],
    package: &Package,
    name: &'static str,
    floor: (u64, u64, u64),
) -> Result<String, FloorError> {
    let instances = packages.iter().filter(|p| p.name == name).count();
    if instances != 1 {
        return Err(FloorError::Instances(name, instances));
    }
    let source = package.source.clone().unwrap_or_else(|| "path".to_owned());
    if source != CRATES_IO {
        return Err(FloorError::Source(name, source));
    }
    let version = package.version.clone();
    let parts: Vec<u64> = version
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .map_err(|_| FloorError::Unverified(name, version.clone()))?;
    let [major, minor, patch] = parts[..] else {
        return Err(FloorError::Unverified(name, version));
    };
    if (major, minor, patch) < floor {
        return Err(FloorError::Below(name, version));
    }
    Ok(version)
}

/// Checks a lock file and returns the versions of option-chain-orderbook
/// and of the orderbook-rs it uses.
fn check_floor(lock: &str) -> Result<(String, String), FloorError> {
    let packages = parse_lock(lock)?;
    let ocob = packages
        .iter()
        .find(|p| p.name == OPTION_CHAIN)
        .ok_or(FloorError::Missing(OPTION_CHAIN))?;
    let ocob_version = check_package(&packages, ocob, OPTION_CHAIN, OPTION_CHAIN_FLOOR)?;
    // A lock dependency is "name", or "name version [(source)]" when several
    // packages of that name are locked.
    let dep = ocob
        .dependencies
        .iter()
        .find(|d| d.split(' ').next() == Some(ORDERBOOK))
        .ok_or(FloorError::NoOrderbook)?;
    let dep_version = dep.split(' ').nth(1);
    let orderbook = packages
        .iter()
        .find(|p| p.name == ORDERBOOK && dep_version.is_none_or(|v| p.version == v))
        .ok_or(FloorError::Missing(ORDERBOOK))?;
    let orderbook_version = check_package(&packages, orderbook, ORDERBOOK, ORDERBOOK_FLOOR)?;
    Ok((ocob_version, orderbook_version))
}

/// XM7-05: the lock this crate is built with: the workspace's in the git
/// work tree (`tests/dependency_floor_workspace.rs` reads it too), the
/// package's own `Cargo.lock` from an unpacked `.crate`.
#[test]
fn the_resolved_orderbook_rs_is_at_least_the_floor() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest.join("../../Cargo.lock");
    let path = if workspace.is_file() {
        workspace
    } else {
        manifest.join("Cargo.lock")
    };
    let result = std::fs::read_to_string(&path)
        .map_err(|e| FloorError::Unreadable(format!("{}: {e}", path.display())))
        .and_then(|lock| check_floor(&lock));
    match result {
        Ok((ocob, orderbook)) => {
            println!("option-chain-orderbook {ocob} on orderbook-rs {orderbook}");
        }
        Err(error) => panic!("an upstream book crate is below its floor: {error:?}"),
    }
}

/// A lock with one OCOB at `ocob` depending on the first of the given
/// orderbook-rs packages, as `(version, source)`.
fn lock_with(ocob: &str, orderbooks: &[(&str, Option<&str>)]) -> String {
    let dep = match orderbooks {
        [(version, _), _, ..] => format!("orderbook-rs {version}"),
        _ => "orderbook-rs".to_owned(),
    };
    let mut lock = format!(
        "version = 4\n\n[[package]]\nname = \"option-chain-orderbook\"\nversion = \"{ocob}\"\n\
         source = \"{CRATES_IO}\"\nchecksum = \"00\"\ndependencies = [\n \"chrono\",\n \"{dep}\",\n]\n"
    );
    for (version, source) in orderbooks {
        lock.push_str(&format!(
            "\n[[package]]\nname = \"orderbook-rs\"\nversion = \"{version}\"\n"
        ));
        if let Some(source) = source {
            lock.push_str(&format!("source = \"{source}\"\n"));
        }
        lock.push_str("dependencies = [\"uuid\"]\n");
    }
    lock
}

fn lock(orderbooks: &[(&str, Option<&str>)]) -> String {
    lock_with("0.14.3", orderbooks)
}

#[test]
fn the_floor_accepts_0_15_2_and_later_and_rejects_the_rest_typed() {
    let ok = |v: &str| check_floor(&lock(&[(v, Some(CRATES_IO))])).map(|(_, ob)| ob);
    let below = |v: &str| Err(FloorError::Below(ORDERBOOK, v.to_owned()));
    assert_eq!(ok("0.15.2"), Ok("0.15.2".to_owned()));
    assert_eq!(ok("0.15.10"), Ok("0.15.10".to_owned()));
    assert_eq!(ok("0.16.0"), Ok("0.16.0".to_owned()));
    assert_eq!(ok("0.15.1"), below("0.15.1"));
    assert_eq!(ok("0.14.9"), below("0.14.9"));
    assert_eq!(
        ok("0.15.2-rc.1"),
        Err(FloorError::Unverified(ORDERBOOK, "0.15.2-rc.1".to_owned()))
    );
    assert_eq!(
        check_floor(&lock(&[("0.15.2", None)])),
        Err(FloorError::Source(ORDERBOOK, "path".to_owned()))
    );
    assert_eq!(
        check_floor(&lock(&[(
            "0.15.2",
            Some("git+https://example.invalid/ob#abc")
        )])),
        Err(FloorError::Source(
            ORDERBOOK,
            "git+https://example.invalid/ob#abc".to_owned()
        ))
    );
    assert_eq!(
        check_floor(&lock(&[
            ("0.15.2", Some(CRATES_IO)),
            ("0.15.1", Some(CRATES_IO))
        ])),
        Err(FloorError::Instances(ORDERBOOK, 2))
    );
    assert_eq!(
        check_floor("version = 4\n"),
        Err(FloorError::Missing(OPTION_CHAIN))
    );
}

#[test]
fn the_floor_requires_option_chain_orderbook_0_14_3() {
    let with = |v: &str| check_floor(&lock_with(v, &[("0.15.2", Some(CRATES_IO))]));
    assert_eq!(
        with("0.14.3"),
        Ok(("0.14.3".to_owned(), "0.15.2".to_owned()))
    );
    assert_eq!(
        with("0.14.2"),
        Err(FloorError::Below(OPTION_CHAIN, "0.14.2".to_owned()))
    );
}

#[test]
fn the_lock_parser_reads_inline_and_multiline_dependencies() {
    let packages = parse_lock(
        "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n\
         dependencies = [\"b\", \"c 2.0.0\"]\n\n[[package]]\nname = \"b\"\nversion = \"0.1.0\"\n\
         dependencies = [\n \"d\",\n \"e 1.0.0 (registry+x)\",\n]\n\n[metadata]\nk = \"v\"\n",
    )
    .unwrap();
    assert_eq!(packages.len(), 2);
    assert_eq!(packages[0].dependencies, ["b", "c 2.0.0"]);
    assert_eq!(packages[1].dependencies, ["d", "e 1.0.0 (registry+x)"]);
    assert_eq!(
        parse_lock("[[package]]\nversion = \"1\"\n").unwrap_err(),
        FloorError::Malformed("name")
    );
}
