// Allowlisted in scripts/fixtures/wrapping-gate/allowlist.txt.
fn fold(h: u64, b: u64) -> u64 { (h ^ b).wrapping_mul(0x100000001b3) }
