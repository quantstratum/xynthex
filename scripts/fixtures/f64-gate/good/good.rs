// Nothing below may be rejected by scripts/f64-gate.sh.
// A comment that mentions x.exp() is fine.
fn good(x: f64, y: f64) -> f64 {
    let a = libm::exp(x);
    let b = libm::log(y);
    let c = x.sqrt() + x * y - x / y;
    let d = x.mul_add(y, 1.0);
    let expiry = 3.0_f64.max(x);
    a + b + c + d + expiry
}
