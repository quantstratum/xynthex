// Every `let` line below must be rejected by scripts/float-literal-gate.sh.
fn bad(n: u64) -> u64 {
    let a = 1.5;
    let b = 2.;
    let c = 1e3;
    let d = -1.5e-3;
    let e = 2.0_f64;
    let f = 1f32;
    let g = (n, 0.25);
    let h = [3_000.5];
    n
}
