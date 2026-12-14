// Every line below must be rejected by scripts/f64-gate.sh.
fn bad(x: f64, y: f64) -> f64 {
    let a = x.exp();
    let b = x.ln();
    let c = x.powf(y);
    let d = x.sin() + x.cos();
    let e = f64::exp(x);
    let f = x.log10();
    let g = x.powi(3);
    let h = f32::tanh(1.0) as f64;
    a + b + c + d + e + f + g + h
}
