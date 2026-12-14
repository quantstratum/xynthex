//! XM7-02b: the build identity in the git workspace.
//!
//! Reads the git work tree and the workspace `Cargo.lock`, outside the
//! crate: left out of the package (`exclude` in `Cargo.toml`, XM7-05).

use xynthex_scenarios::run_files::fingerprint_input;
use xynthex_tape::manifest::hash_bytes;

/// XM7-02b: in the git workspace the build identity is git's and the
/// workspace lock's.
#[test]
fn a_workspace_build_records_git_values() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let input = fingerprint_input();
    for (name, tree) in input.source_trees.as_slice() {
        let head = git(&["rev-parse", &format!("HEAD:crates/{name}")]);
        assert_eq!(tree.trim_end_matches("+dirty"), head, "{name}");
    }
    let build = xynthex_scenarios::run_files::running_build(&input);
    assert_eq!(build.git_commit, git(&["rev-parse", "HEAD"]));
    let lock = std::fs::read(format!("{root}/Cargo.lock")).unwrap();
    assert_eq!(build.cargo_lock, hash_bytes(&lock));
}
