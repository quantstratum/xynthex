// Probe for scripts/lint-selftest.sh: copied into every crate of a scratch
// copy of the workspace. Each banned item appears in alias, full path or
// UFCS form; the crate's own clippy.toml must report every one of them in
// the core and agent crates, and none in the driver.
#![allow(dead_code, unused_imports, deprecated)]

use std::collections::HashMap as Map;
use std::time::SystemTime as Clock;

fn wall_clock() {
    let _ = Clock::now();
}

fn monotonic_clock() {
    let _ = std::time::Instant::now();
}

fn thread() {
    let _ = std::thread::spawn(|| {});
}

fn environment() {
    let _ = std::env::var("XYNTHEX");
    let _ = std::env::var_os("XYNTHEX");
}

fn random_sources() -> u8 {
    let _ = uuid::Uuid::new_v4();
    let _ = rand::rng();
    let _ = rand::thread_rng();
    rand::random()
}

fn hashed() {
    let _: Map<u8, u8> = Map::new();
    let _: std::collections::hash_map::HashMap<u8, u8> = Default::default();
    let _: std::collections::HashSet<u8> = Default::default();
    let _ = dashmap::DashMap::<u8, u8>::new();
    let _ = std::hash::RandomState::new();
    let _ = ahash::RandomState::new();
}

fn transcendentals(x: f64, y: f32) -> f64 {
    <f64>::exp(x) + f64::ln(x) + x.powf(2.0) + f64::from(y.sin())
}

fn decimal() -> rust_decimal::Decimal {
    use rust_decimal::MathematicalOps;
    rust_decimal::Decimal::ONE.exp() // f64-gate: decimal
}
