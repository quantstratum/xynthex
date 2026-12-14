// The line after each `// reject (next line)` marker must be rejected by
// scripts/wrapping-gate.sh, and no other line: each one drops, hides or
// could drop the overflow flag. No line carries a trailing comment, so
// each is rejected by its own shape.
fn dropped(a: u64, b: u64) -> u64 {
    // reject (next line)
    let x = a.overflowing_add(b).0;
    // reject (next line)
    let (y, _) = a.overflowing_sub(b);
    // reject (next line)
    let (z, _c) = u64::overflowing_mul(a, b);
    // reject (next line)
    let t = a.overflowing_add(b);
    // reject (next line)
    let (s, c) = (a.overflowing_add(b).0, false);
    // reject (next line)
    let (p, q) = a.overflowing_add(b.overflowing_add(1).0);
    // reject (next line)
    let (m, n) = (a, b.overflowing_add(1));
    // Only the one-call-per-line check rejects this one: two results meet
    // and one flag is lost.
    // reject (next line)
    let (w, d) = a.overflowing_add(b).max(b.overflowing_add(a));
    // reject (next line)
    let f = u64::overflowing_add;
    // reject (next line)
    let k = a.carrying_add(b, false).0;
    // reject (next line)
    let (r, _) = a.borrowing_sub(b, false);
    // reject (next line)
    let (h, o) = a.overflowing_add(b) .1;
    // Only the tuple field check rejects this one: it keeps the one-line
    // `let (x, flag) = ...;` shape.
    // reject (next line)
    let (i, j) = a.overflowing_add(b).0.to_le_bytes().split_at(4);
    // A trailing comment does not hide a dropped flag.
    // reject (next line)
    let (g, _) = a.overflowing_add(b); // checked elsewhere
    let (e, l) =
        // reject (next line)
        a.overflowing_add(b);
    // reject (next line)
    match a.overflowing_add(b) {
        (v, false) => v,
        (_, true) => 0,
    }
}
