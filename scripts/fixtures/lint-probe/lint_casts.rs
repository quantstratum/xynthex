// Probe for scripts/lint-selftest.sh: each function makes one lossy cast that
// the workspace lints must reject.
#![allow(dead_code)]

fn truncation(x: u64) -> u32 {
    x as u32
}

fn wrap(x: u64) -> i64 {
    x as i64
}

fn sign_loss(x: i64) -> u64 {
    x as u64
}
