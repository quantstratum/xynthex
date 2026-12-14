// Nothing below may be rejected by scripts/float-literal-gate.sh.
// A comment with 1.5 is fine.
fn good(t: (u64, u64), v: &[u64]) -> u64 {
    let version = "1.99.1";
    let hex = 0x1e3_u64;
    let range: u64 = (0..5).sum();
    let field = t.0 + t.1;
    let max = 1_u64.max(2);
    let slice = &v[1..];
    let big = 1_000_000_u64;
    let _ = (version, slice);
    hex + range + field + max + big
}
