// The line after each `// reject (next line)` marker must be rejected by
// scripts/wrapping-gate.sh, and no other line.
// reject (next line)
use std::num::Wrapping as W;
fn total(a: u64, b: u64) -> u64 {
    // reject (next line)
    let x = a.wrapping_add(b);
    // reject (next line)
    let y = std::num::Wrapping(a) + W(b);
    // reject (next line)
    let z: std::num::Wrapping<u64> = y;
    // reject (next line)
    let u = u64::wrapping_add(a, b);
    // reject (next line)
    let v = <u64>::wrapping_mul(a, b);
    // reject (next line)
    let w = core::primitive::u64::wrapping_sub (a, b);
    // reject (next line)
    let f = [a, b].into_iter().fold(0, u64::wrapping_add);
    let g = a
        // reject (next line)
        .wrapping_neg();
    x + z.0 + u + v + w + f + g
}
