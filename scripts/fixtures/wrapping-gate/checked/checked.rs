// Checked uses of the overflow flag: scripts/wrapping-gate.sh must accept
// every line of this file. It is not on the fixture allowlist.
// A comment that names a.wrapping_add(b) or u64::overflowing_add is ignored.
fn add(a: u64, b: u64) -> Option<u64> {
    let (sum, overflow) = a.overflowing_add(b);
    if overflow { None } else { Some(sum) }
}
fn limbs(a: [u64; 2], b: [u64; 2]) -> Option<[u64; 2]> {
    let (lo, carry) = a[0].overflowing_add(b[0]);
    let (mut hi, high) = u64::overflowing_add(a[1], b[1]); // high limb
    let (hi2, carry2) = hi.carrying_add(0, carry);
    let (_, borrow) = <u64>::overflowing_sub(hi2, 1);
    hi = hi2;
    if high || carry2 || borrow { None } else { Some([lo, hi]) }
}
