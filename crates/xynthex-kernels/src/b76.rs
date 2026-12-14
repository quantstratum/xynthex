//! The exchange Black-76 (CORE 8.5, ECON 6.8): undiscounted prices on `libm`.
//!
//! It takes no rate and computes no discount: the core applies `D * m/N` in
//! `Decimal`.
//!
//! # Number boundary
//!
//! A `Decimal` input goes to the nearest `f64`, ties to even, through its
//! exact decimal text and Rust's correctly rounded `str::parse`. An output is
//! the exact binary value converted by `Decimal::from_f64_retain` (integer
//! arithmetic on its bits), so the `rust_decimal` version is part of the core
//! fingerprint.

use rust_decimal::Decimal;

/// Why a price cannot be computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum B76Error {
    /// The forward or the strike is not positive, or the volatility or the
    /// time is negative.
    #[error("invalid Black-76 input: {0}")]
    InvalidInput(&'static str),
    /// A value did not convert across the boundary.
    #[error("a Black-76 value left the representable range")]
    OutOfRange,
}

/// `N(x) = 0.5 * erfc(-x / sqrt(2))`.
#[must_use]
pub fn normal_cdf(x: f64) -> f64 {
    0.5 * libm::erfc(-x / core::f64::consts::SQRT_2)
}

/// The undiscounted `(c', p')` for `f > 0`, `k > 0`, `sigma >= 0` and
/// `tau_eff >= 0`. With no variance it is the intrinsic value.
#[must_use]
pub fn undiscounted(f: f64, k: f64, sigma: f64, tau_eff: f64) -> (f64, f64) {
    let vol = sigma * tau_eff.sqrt();
    if vol <= 0.0 {
        return ((f - k).max(0.0), (k - f).max(0.0));
    }
    let d1 = (libm::log(f / k) + sigma * sigma * tau_eff / 2.0) / vol;
    let d2 = d1 - vol;
    (
        f * normal_cdf(d1) - k * normal_cdf(d2),
        k * normal_cdf(-d2) - f * normal_cdf(-d1),
    )
}

fn to_f64(value: Decimal, name: &'static str) -> Result<f64, B76Error> {
    value
        .to_string()
        .parse::<f64>()
        .map_err(|_| B76Error::InvalidInput(name))
}

fn from_f64(value: f64) -> Result<Decimal, B76Error> {
    Decimal::from_f64_retain(value).ok_or(B76Error::OutOfRange)
}

/// The undiscounted `(c', p')` across the `Decimal` boundary.
///
/// # Errors
///
/// [`B76Error`].
pub fn prices(
    f: Decimal,
    k: Decimal,
    sigma: Decimal,
    tau_eff: Decimal,
) -> Result<(Decimal, Decimal), B76Error> {
    if f <= Decimal::ZERO {
        return Err(B76Error::InvalidInput("forward"));
    }
    if k <= Decimal::ZERO {
        return Err(B76Error::InvalidInput("strike"));
    }
    if sigma < Decimal::ZERO {
        return Err(B76Error::InvalidInput("sigma"));
    }
    if tau_eff < Decimal::ZERO {
        return Err(B76Error::InvalidInput("tau_eff"));
    }
    let (call, put) = undiscounted(
        to_f64(f, "forward")?,
        to_f64(k, "strike")?,
        to_f64(sigma, "sigma")?,
        to_f64(tau_eff, "tau_eff")?,
    );
    Ok((from_f64(call)?, from_f64(put)?))
}
