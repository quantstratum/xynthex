// Escape probe for scripts/lint-selftest.sh: every attribute below tries
// to lift a ban. With the bans forbidden, each `allow`, `expect` and
// `cfg_attr` must be error E0453, and `allow(warnings)` must leave the ban
// in force.
#![allow(dead_code)]

#[allow(clippy::disallowed_methods)]
fn allow_lint() -> u128 {
    std::time::Instant::now().elapsed().as_nanos()
}

#[expect(clippy::disallowed_methods)]
fn expect_lint() {
    let _ = std::time::SystemTime::now();
}

#[cfg_attr(all(), allow(clippy::disallowed_types))]
fn cfg_attr_lint() -> std::collections::HashMap<u8, u8> {
    Default::default()
}

#[allow(clippy::style)]
fn allow_style() {
    let _ = std::env::var("XYNTHEX");
}

#[allow(clippy::all)]
fn allow_all() {
    let _ = std::thread::spawn(|| {});
}

#[allow(warnings)]
fn allow_warnings() -> u128 {
    use std::time::Instant as Clock;
    Clock::now().elapsed().as_nanos()
}
