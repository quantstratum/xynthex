//! The crate's copy of the X-M5 `entry.xm` (the `expiry-pinning` gate
//! entry) equals the one in the registry.
//!
//! The registry is outside the crate, so this test is left out of the
//! packaged `.crate` (`exclude` in `Cargo.toml`, XM7-05).

#[test]
fn the_xm5_fixture_is_the_registry_entry() {
    let copy = include_bytes!("../testdata/xm5-entry.xm");
    let registry = include_bytes!(
        "../../../registry/entries/b5b87d86118664ddb6fad23c487e9fc2e7c6f1054d0cb36ad5c15307d3040c05/entry.xm"
    );
    assert_eq!(copy.as_slice(), registry.as_slice());
}
