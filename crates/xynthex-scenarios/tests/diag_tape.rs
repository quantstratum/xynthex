//! The gateway's diagnostic vocabulary is not in `xynthex-tape` (XM4-09e).
//!
//! Reads the sources of `xynthex-tape`, outside the crate: left out of the
//! package (`exclude` in `Cargo.toml`, XM7-05).

#[test]
fn the_gateway_vocabulary_is_not_in_the_tape_crate() {
    let tape = include_str!("../../xynthex-tape/src/diag.rs");
    for name in [
        "GatewayLine",
        "GatewayWriter",
        "EdgeReject",
        "LogonId",
        "DiagConfig",
    ] {
        assert!(!tape.contains(name), "{name} is in xynthex-tape");
    }
}
