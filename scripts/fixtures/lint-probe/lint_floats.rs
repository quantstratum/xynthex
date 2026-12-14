// Float probe for scripts/lint-selftest.sh, added to the float free crates:
// inferred floats name no f64 type, so the type ban alone does not see
// them. float_arithmetic and float_cmp must fire, and the float literal
// gate must reject every literal.
#![allow(dead_code)]

fn arithmetic(n: u64) -> u64 {
    let x = 1.5;
    let y = 2.0;
    (if n == 0 { x * y } else { x + y }) as u64
}

fn comparison(n: u64) -> bool {
    let x = 1.5;
    x == 2.0 && n > 0
}

fn bare_literal() -> u64 {
    let x = -1.5e3;
    x as u64
}
