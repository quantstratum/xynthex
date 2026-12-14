//! The pin of `RUST_TOOLCHAIN` matches the workspace toolchain files.
//!
//! The files are outside the crate, so this test is left out of the
//! packaged `.crate` (`exclude` in `Cargo.toml`, XM7-05): it runs in the
//! git workspace only.

use xynthex_tape::RUST_TOOLCHAIN;

fn channel(toolchain_file: &str) -> Option<&str> {
    toolchain_file
        .lines()
        .find_map(|line| line.strip_prefix("channel = \""))
        .and_then(|rest| rest.strip_suffix('"'))
}

#[test]
fn the_pin_matches_the_toolchain_files() {
    let workspace = include_str!("../../../rust-toolchain.toml");
    let bench = include_str!("../../../bench/rust-toolchain.toml");
    assert_eq!(channel(workspace), Some(RUST_TOOLCHAIN));
    assert_eq!(channel(bench), Some(RUST_TOOLCHAIN));
}
