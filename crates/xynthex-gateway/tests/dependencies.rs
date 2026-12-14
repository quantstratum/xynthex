//! Edge rule 1 (X-M4 plan section 2): no core crate, the driver or the
//! agents depend, directly or through others, on an edge crate, on
//! `ironfix-*` or `ironsbe-*`, or on an async runtime. Checked on the
//! resolved graph of `Cargo.lock`, dev-dependencies included.
//!
//! **One recorded exception.** `orderbook-rs` 0.15 depends on `tokio`
//! unconditionally, and the core depends on `orderbook-rs` (ADR 0013), so
//! `tokio` is in the core's graph on main already. The core starts no
//! runtime and calls no `tokio` item; the exception is that one edge,
//! `orderbook-rs -> tokio`, and nothing else may reach a runtime. It is
//! reported to the coordinator (XM4-09) for the plan to record or for an
//! upstream issue.

use std::collections::{BTreeMap, BTreeSet};

/// Crates below the edges.
const PROTECTED: [&str; 6] = [
    "xynthex-types",
    "xynthex-core",
    "xynthex-kernels",
    "xynthex-tape",
    "xynthex-driver",
    "xynthex-agents",
];

/// Async runtimes and executors.
const RUNTIMES: [&str; 10] = [
    "tokio",
    "async-std",
    "smol",
    "async-executor",
    "futures-executor",
    "async-global-executor",
    "glommio",
    "monoio",
    "actix-rt",
    "tokio-uring",
];

fn forbidden(name: &str) -> bool {
    matches!(
        name,
        "xynthex-gateway"
            | "xynthex-fix"
            | "xynthex-fix-client"
            | "xynthex-sbe"
            | "xynthex-ws"
            | "xynthex-scenarios"
            // The history store (XM9-M1b) and its SQLite: edges only.
            | "xynthex-history"
            | "rusqlite"
            | "libsqlite3-sys"
    ) || RUNTIMES.contains(&name)
        || name.starts_with("ironfix-")
        || name.starts_with("ironsbe-")
}

/// Package name to the names it depends on.
fn graph(lock: &str) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for block in lock.split("[[package]]").skip(1) {
        let mut name = None;
        let mut deps = Vec::new();
        let mut in_deps = false;
        for line in block.lines() {
            let line = line.trim();
            if let Some(n) = line.strip_prefix("name = \"") {
                name = Some(n.trim_end_matches('"').to_owned());
            } else if line.starts_with("dependencies = [") {
                in_deps = true;
            } else if in_deps {
                if line.starts_with(']') {
                    in_deps = false;
                } else {
                    // `"name"`, or `"name version"` when several resolve.
                    let dep = line.trim_matches(|c| c == '"' || c == ',');
                    deps.push(dep.split(' ').next().unwrap_or(dep).to_owned());
                }
            }
        }
        if let Some(name) = name {
            out.entry(name).or_insert_with(Vec::new).extend(deps);
        }
    }
    out
}

/// Edges the rule tolerates, by decision (see the module docs).
const EXCEPTIONS: [(&str, &str); 1] = [("orderbook-rs", "tokio")];

/// The first forbidden crate reachable from a protected one, with its path.
fn violation(lock: &str) -> Option<Vec<String>> {
    violation_from(lock, &PROTECTED)
}

fn violation_from(lock: &str, roots: &[&str]) -> Option<Vec<String>> {
    let g = graph(lock);
    for &root in roots {
        let mut seen = BTreeSet::new();
        let mut stack = vec![vec![root.to_owned()]];
        while let Some(path) = stack.pop() {
            let last = path.last().unwrap().clone();
            if forbidden(&last) {
                return Some(path);
            }
            if !seen.insert(last.clone()) {
                continue;
            }
            for dep in g.get(&last).into_iter().flatten() {
                if EXCEPTIONS.contains(&(last.as_str(), dep.as_str())) {
                    continue;
                }
                let mut next = path.clone();
                next.push(dep.clone());
                stack.push(next);
            }
        }
    }
    None
}

fn lock() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock")).unwrap()
}

#[test]
fn nothing_below_the_edges_reaches_an_edge_or_a_runtime() {
    let lock = lock();
    assert!(graph(&lock).contains_key("xynthex-gateway"));
    assert_eq!(violation(&lock), None);
}

#[test]
fn a_driver_that_reached_tokio_is_caught() {
    let lock = lock().replacen(
        "name = \"xynthex-driver\"",
        "name = \"xynthex-driver\"\ndependencies = [\n \"xynthex-gateway\",\n]",
        1,
    );
    let path = violation_from(&lock, &["xynthex-driver"]).expect("a violation");
    assert_eq!(path, ["xynthex-driver", "xynthex-gateway"]);
    let lock = format!(
        "{}\n[[package]]\nname = \"xynthex-agents\"\ndependencies = [\n \"tokio 1.0.0\",\n]\n",
        self::lock()
    );
    assert!(violation(&lock).is_some());
}

/// No crate below the edges lists `tokio` or another runtime as a direct
/// dependency: the one tolerated path is through `orderbook-rs`. Nor does
/// `xynthex-gateway` itself: it has no runtime (gateway.md 2).
#[test]
fn no_core_crate_or_the_gateway_depends_on_a_runtime_directly() {
    let g = graph(&lock());
    for root in PROTECTED.iter().chain(&["xynthex-gateway"]) {
        for dep in g.get(*root).into_iter().flatten() {
            assert!(
                !RUNTIMES.contains(&dep.as_str()),
                "{root} depends on {dep} directly"
            );
            if *root != "xynthex-gateway" {
                assert!(!forbidden(dep), "{root} depends on {dep} directly");
            }
        }
    }
}

/// The recorded exception is still needed: if `orderbook-rs` no longer
/// brings `tokio`, the exception must go (review F10).
#[test]
fn the_tokio_exception_is_still_needed() {
    let g = graph(&lock());
    assert!(
        g.get("orderbook-rs")
            .is_some_and(|d| d.iter().any(|x| x == "tokio")),
        "orderbook-rs no longer depends on tokio: remove the exception"
    );
}

/// The code of a source line: the line up to a `//` that is not inside a
/// string literal.
fn code_of(line: &str) -> &str {
    let mut in_str = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else if b == b'"' {
            in_str = true;
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            return &line[..i];
        }
    }
    line
}

#[test]
fn comments_are_cut_outside_strings_only() {
    assert_eq!(code_of("let x = 1; // tokio"), "let x = 1; ");
    assert_eq!(
        code_of(r#"let u = "http://a"; tokio::spawn"#),
        r#"let u = "http://a"; tokio::spawn"#
    );
}

/// No source file below the edges starts or calls a runtime: no `tokio`
/// path, no `async` function, no `.await`, no `block_on`.
#[test]
fn no_core_source_starts_or_calls_a_runtime() {
    fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut sources = Vec::new();
    for krate in PROTECTED {
        files(&root.join(krate).join("src"), &mut sources);
    }
    assert!(sources.len() > 20);
    for path in sources {
        let text = std::fs::read_to_string(&path).unwrap();
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            for banned in [
                "tokio",
                "async fn",
                "async move",
                ".await",
                "block_on",
                "async_std",
            ] {
                assert!(
                    !code.contains(banned),
                    "{}:{}: `{banned}` below the edges",
                    path.display(),
                    n + 1
                );
            }
        }
    }
}

/// Gate item 8 (X-M4 plan section 6): every `ironfix-*` and `ironsbe-*`
/// package in `Cargo.lock` is a published release from crates.io, and no
/// manifest of the workspace, nor `.cargo/config.toml`, patches a
/// dependency (vision 4.8).
#[test]
fn ironfix_and_ironsbe_are_published_releases_with_no_patch() {
    const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
    let lock = lock();
    let mut seen = 0;
    for package in lock.split("[[package]]").skip(1) {
        let field = |key: &str| {
            package.lines().find_map(|l| {
                l.strip_prefix(key)
                    .and_then(|r| r.trim().strip_prefix('='))
                    .map(|v| v.trim().trim_matches('"').to_owned())
            })
        };
        let name = field("name").unwrap_or_default();
        if name.starts_with("ironfix-") || name.starts_with("ironsbe-") {
            seen += 1;
            assert_eq!(
                field("source").as_deref(),
                Some(CRATES_IO),
                "{name} is not a crates.io release"
            );
        }
    }
    assert!(seen > 0, "the lock has IronFix packages");
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let mut manifests = vec![std::path::PathBuf::from(root).join("Cargo.toml")];
    for dir in std::fs::read_dir(std::path::Path::new(root).join("crates")).unwrap() {
        manifests.push(dir.unwrap().path().join("Cargo.toml"));
    }
    // Cargo's own configuration can patch too.
    manifests.push(
        std::path::Path::new(root)
            .join(".cargo")
            .join("config.toml"),
    );
    manifests.push(std::path::Path::new(root).join(".cargo").join("config"));
    for m in manifests.iter().filter(|m| m.exists()) {
        let text = std::fs::read_to_string(m).unwrap();
        assert!(
            !text.lines().any(|l| l.trim_start().starts_with("[patch")),
            "{} has a [patch] section",
            m.display()
        );
    }
}
