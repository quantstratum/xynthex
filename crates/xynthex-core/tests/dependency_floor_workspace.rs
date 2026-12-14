//! The workspace `Cargo.lock` is the one the crates build with in the git
//! work tree: its resolved book crates are those the floor test reads.
//!
//! Reads the workspace, outside the crate: left out of the package
//! (`exclude` in `Cargo.toml`, XM7-05).

#[test]
fn the_workspace_lock_names_the_book_crates() {
    let lock = include_str!("../../../Cargo.lock");
    for name in ["option-chain-orderbook", "orderbook-rs"] {
        assert!(
            lock.contains(&format!("name = \"{name}\"\n")),
            "{name} is not in the workspace Cargo.lock"
        );
    }
}
