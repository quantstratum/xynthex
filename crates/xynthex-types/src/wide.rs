//! Unsigned 768-bit integers for exact products, sums of products,
//! comparisons and single roundings.
//!
//! # Provenance
//!
//! The integer core (`U768` and its operations, `round_to_dp` and
//! `to_decimal`) is copied from arbitrage-rs `src/wide.rs` at commit
//! `32bc199f89c343d62e54461831ddf0d79990ac3b` (released in arbitrage-rs
//! 0.1.0, tag `v0.1.0`, commit `f85d60c`; MIT, Copyright (c) 2026 Joaquin Bejar Garcia). A fix to either copy must be
//! applied to the other. Differences from that copy:
//!
//! - the float conversion and the shift helpers it needed are not copied
//!   (no `f64` in the core, CORE 2.4 rule 5);
//! - factors are [`Factor`]s, so full `u128` and `i128` integers (ticks,
//!   lots, quanta) enter without passing through a 96-bit `Decimal`
//!   mantissa;
//! - results convert directly to an `i128` count of `10^-dp` units
//!   ([`Exact::round_to_units`]) as well as to a `Decimal`;
//! - the misplaced doc comment of `round_to_dp` in the source is fixed.
//!
//! # Range
//!
//! A `Decimal` mantissa is below `2^96` and an integer factor below `2^128`.
//! A product of up to four such factors is below `2^512` at a scale of at
//! most 112, and aligning it to a common scale multiplies it by at most
//! `10^112 < 2^373`; the operations check and report overflow instead of
//! wrapping in every case.
//!
//! Any product, alignment, sum or quotient whose exact magnitude needs more
//! than 768 bits is reported as [`TypesError::Overflow`]; it is never
//! truncated, wrapped or rounded.

use crate::error::{Result, TypesError};
use core::cmp::Ordering;
use rust_decimal::Decimal;

/// Largest scale of a `Decimal`.
pub(crate) const MAX_SCALE: u32 = 28;

const LIMBS: usize = 12;

/// How a value is rounded, once, to a number of decimal places.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rounding {
    /// Toward positive infinity.
    Up,
    /// Toward negative infinity.
    Down,
    /// Toward zero (truncation).
    TowardZero,
    /// To the nearest value, ties to even.
    HalfEven,
}

/// One factor of an exact product.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Factor {
    /// A decimal coefficient (a tick, a rate, a published value).
    Dec(Decimal),
    /// A signed integer (cash or base quanta, a signed position).
    Int(i128),
    /// An unsigned integer (ticks, lots, `k_cash`).
    UInt(u128),
}

impl From<Decimal> for Factor {
    fn from(d: Decimal) -> Self {
        Self::Dec(d)
    }
}

impl From<i128> for Factor {
    fn from(x: i128) -> Self {
        Self::Int(x)
    }
}

impl From<u128> for Factor {
    fn from(x: u128) -> Self {
        Self::UInt(x)
    }
}

impl Factor {
    /// `(magnitude, scale, negative)`.
    fn parts(self) -> (u128, u32, bool) {
        match self {
            Self::Dec(d) => (
                d.mantissa().unsigned_abs(),
                d.scale(),
                d.is_sign_negative() && !d.is_zero(),
            ),
            Self::Int(x) => (x.unsigned_abs(), 0, x < 0),
            Self::UInt(x) => (x, 0, false),
        }
    }
}

/// Little-endian 64-bit limbs.
/// The low 64 bits of `x`: the one place limb arithmetic truncates.
#[inline]
const fn low_limb(x: u128) -> u64 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "taking the low limb is the point; the caller keeps the high bits"
    )]
    let limb = x as u64;
    limb
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct U768([u64; LIMBS]);

impl U768 {
    pub(crate) const ZERO: Self = Self([0; LIMBS]);

    pub(crate) fn from_u128(x: u128) -> Self {
        let mut limbs = [0; LIMBS];
        limbs[0] = low_limb(x);
        limbs[1] = low_limb(x >> 64);
        Self(limbs)
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.0.iter().all(|l| *l == 0)
    }

    fn to_u128(self) -> Option<u128> {
        if self.0[2..].iter().any(|l| *l != 0) {
            return None;
        }
        Some(u128::from(self.0[0]) | (u128::from(self.0[1]) << 64))
    }

    /// `self * other`, or `None` if the product needs more than 768 bits.
    pub(crate) fn checked_mul(&self, other: &Self) -> Option<Self> {
        // Most factors fill one or two limbs: the zero limbs above them add
        // nothing to the product.
        let (x, y) = (&self.0[..self.limbs()], &other.0[..other.limbs()]);
        let mut out = [0u64; LIMBS * 2];
        for (i, a) in x.iter().enumerate() {
            let mut carry = 0u128;
            for (j, b) in y.iter().enumerate() {
                let cur = u128::from(out[i + j]) + u128::from(*a) * u128::from(*b) + carry;
                out[i + j] = low_limb(cur);
                carry = cur >> 64;
            }
            out[i + y.len()] = low_limb(carry);
        }
        if out[LIMBS..].iter().any(|l| *l != 0) {
            return None;
        }
        let mut limbs = [0; LIMBS];
        limbs.copy_from_slice(&out[..LIMBS]);
        Some(Self(limbs))
    }

    /// `self * 10^k`, or `None` on overflow.
    pub(crate) fn checked_mul_pow10(&self, k: u32) -> Option<Self> {
        // The largest power of ten in a `u128` is the 38th.
        const STEP: u32 = 38;
        let mut r = *self;
        let mut left = k;
        while left > 0 {
            let step = left.min(STEP);
            r = r.checked_mul(&Self::from_u128(10u128.pow(step)))?;
            left -= step;
        }
        Some(r)
    }

    /// The limbs up to the highest one that is not zero.
    fn limbs(&self) -> usize {
        self.0.iter().rposition(|l| *l != 0).map_or(0, |i| i + 1)
    }

    /// `self - other`, for `self >= other`.
    fn sub_no_underflow(&self, other: &Self) -> Self {
        let mut out = [0u64; LIMBS];
        let mut borrow = 0u64;
        for (i, slot) in out.iter_mut().enumerate() {
            let (a, b1) = self.0[i].overflowing_sub(other.0[i]);
            let (a, b2) = a.overflowing_sub(borrow);
            *slot = a;
            borrow = u64::from(b1 || b2);
        }
        Self(out)
    }

    /// `self + other`, or `None` on overflow.
    fn checked_add(&self, other: &Self) -> Option<Self> {
        let mut out = [0u64; LIMBS];
        let mut carry = false;
        for (i, slot) in out.iter_mut().enumerate() {
            let (a, c1) = self.0[i].overflowing_add(other.0[i]);
            let (a, c2) = a.overflowing_add(u64::from(carry));
            *slot = a;
            carry = c1 || c2;
        }
        if carry { None } else { Some(Self(out)) }
    }

    /// `self + 1`, or `None` on overflow.
    fn checked_add_one(&self) -> Option<Self> {
        let mut limbs = self.0;
        for l in &mut limbs {
            let (v, carry) = l.overflowing_add(1);
            *l = v;
            if !carry {
                return Some(Self(limbs));
            }
        }
        None
    }

    /// Bit `i` (little-endian).
    fn bit(&self, i: usize) -> bool {
        (self.0[i / 64] >> (i % 64)) & 1 == 1
    }

    /// `(self / d, self % d)` by binary long division, for `0 < d < 2^767`.
    fn div_rem(&self, d: &Self) -> (Self, Self) {
        if let (Some(x), Some(y)) = (self.to_u128(), d.to_u128()) {
            return (Self::from_u128(x / y), Self::from_u128(x % y));
        }
        let mut q = Self::ZERO;
        let mut r = Self::ZERO;
        // Above the highest limb in use the quotient and the remainder are zero.
        for i in (0..self.limbs() * 64).rev() {
            // r < d < 2^767, so doubling r cannot overflow.
            let mut next = [0u64; LIMBS];
            let mut carry = u64::from(self.bit(i));
            for (k, slot) in next.iter_mut().enumerate() {
                *slot = (r.0[k] << 1) | carry;
                carry = r.0[k] >> 63;
            }
            r = Self(next);
            if r >= *d {
                r = r.sub_no_underflow(d);
                q.0[i / 64] |= 1 << (i % 64);
            }
        }
        (q, r)
    }

    /// `(self / 10, self % 10)`.
    fn div_rem_10(&self) -> (Self, u64) {
        let mut q = [0u64; LIMBS];
        let mut rem = 0u128;
        for i in (0..LIMBS).rev() {
            let cur = (rem << 64) | u128::from(self.0[i]);
            q[i] = low_limb(cur / 10);
            rem = cur % 10;
        }
        (Self(q), low_limb(rem))
    }
}

impl PartialOrd for U768 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for U768 {
    fn cmp(&self, other: &Self) -> Ordering {
        for i in (0..LIMBS).rev() {
            match self.0[i].cmp(&other.0[i]) {
                Ordering::Equal => {}
                o => return o,
            }
        }
        Ordering::Equal
    }
}

/// An exact signed value `±magnitude / 10^scale`.
///
/// It is the input of every rounding helper: a fee, a flow or a margin is
/// formed as one [`Exact::sum_of_products`] and rounded once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exact {
    magnitude: U768,
    scale: u32,
    negative: bool,
}

impl Exact {
    /// The exact value as bytes: sign, scale and magnitude, for a hash.
    #[must_use]
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = vec![u8::from(self.negative)];
        out.extend_from_slice(&self.scale.to_le_bytes());
        for limb in self.magnitude.0 {
            out.extend_from_slice(&limb.to_le_bytes());
        }
        out
    }

    /// Zero.
    pub const ZERO: Self = Self {
        magnitude: U768::ZERO,
        scale: 0,
        negative: false,
    };

    /// The exact product of `factors` (one if empty).
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] if the magnitude needs more than 768 bits.
    pub fn product(factors: &[Factor], op: &'static str) -> Result<Self> {
        // In a `u128` while the product fits one, as most do.
        let mut short = 1u128;
        let mut long: Option<U768> = None;
        let mut scale = 0u32;
        let mut negative = false;
        for f in factors {
            let (m, s, n) = f.parts();
            match (long, short.checked_mul(m)) {
                (None, Some(product)) => short = product,
                (so_far, _) => {
                    let product = so_far
                        .unwrap_or_else(|| U768::from_u128(short))
                        .checked_mul(&U768::from_u128(m))
                        .ok_or(TypesError::Overflow { op })?;
                    long = Some(product);
                }
            }
            scale += s;
            negative ^= n;
        }
        let magnitude = long.unwrap_or_else(|| U768::from_u128(short));
        if magnitude.is_zero() {
            negative = false;
        }
        Ok(Self {
            magnitude,
            scale,
            negative,
        })
    }

    /// The exact sum of products `sum_i prod_j terms[i][j]`, at the largest
    /// scale of the products. A term is negated by including `-1` among its
    /// factors. Nothing is rounded.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] if a product, its alignment or the sum
    /// needs more than 768 bits.
    pub fn sum_of_products(terms: &[&[Factor]], op: &'static str) -> Result<Self> {
        let products = terms
            .iter()
            .map(|t| Self::product(t, op))
            .collect::<Result<Vec<_>>>()?;
        Self::sum(&products, op)
    }

    /// True if strictly below zero.
    #[must_use]
    pub fn is_negative(&self) -> bool {
        self.negative
    }

    /// True if zero.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.magnitude.is_zero()
    }

    /// Exact comparison.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] if aligning the scales needs more than 768
    /// bits.
    pub fn compare(&self, other: &Self) -> Result<Ordering> {
        let scale = self.scale.max(other.scale);
        let align = |v: &Self| {
            v.magnitude
                .checked_mul_pow10(scale - v.scale)
                .ok_or(TypesError::Overflow { op: "compare" })
        };
        let (a, b) = (align(self)?, align(other)?);
        Ok(match (self.negative, other.negative) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => a.cmp(&b),
            (true, true) => b.cmp(&a),
        })
    }

    /// The exact sum of `values`.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] if the sum needs more than 768 bits.
    pub fn sum(values: &[Self], op: &'static str) -> Result<Self> {
        let scale = values.iter().map(|v| v.scale).max().unwrap_or(0);
        let mut acc = Self {
            magnitude: U768::ZERO,
            scale,
            negative: false,
        };
        for v in values {
            let m = v
                .magnitude
                .checked_mul_pow10(scale - v.scale)
                .ok_or(TypesError::Overflow { op })?;
            if acc.negative == v.negative || acc.magnitude.is_zero() {
                acc.magnitude = acc
                    .magnitude
                    .checked_add(&m)
                    .ok_or(TypesError::Overflow { op })?;
                if !m.is_zero() {
                    acc.negative = v.negative;
                }
            } else if acc.magnitude >= m {
                acc.magnitude = acc.magnitude.sub_no_underflow(&m);
            } else {
                acc.magnitude = m.sub_no_underflow(&acc.magnitude);
                acc.negative = v.negative;
            }
        }
        if acc.magnitude.is_zero() {
            acc.negative = false;
        }
        Ok(acc)
    }

    /// `self * factor`, exactly.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] if the product needs more than 768 bits.
    pub fn scaled(&self, factor: Factor, op: &'static str) -> Result<Self> {
        let f = Self::product(&[factor], op)?;
        let magnitude = self
            .magnitude
            .checked_mul(&f.magnitude)
            .ok_or(TypesError::Overflow { op })?;
        Ok(Self {
            negative: !magnitude.is_zero() && (self.negative ^ f.negative),
            magnitude,
            scale: self.scale + f.scale,
        })
    }

    /// The `Decimal` equal to this value.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] or [`TypesError::Inexact`] if no `Decimal`
    /// equals it.
    pub fn to_decimal(&self, op: &'static str) -> Result<Decimal> {
        to_decimal(self.magnitude, self.scale, self.negative, op)
    }

    /// `self / n` rounded once to `dp` decimal places with `mode`, as a
    /// `Decimal`: a mean of `n` values (a TWAP, `A_T`) without an
    /// intermediate rounding.
    ///
    /// # Errors
    ///
    /// [`TypesError::InvalidSpec`] for `n = 0`, [`TypesError::Inexact`] if
    /// `dp` is above 28, and [`TypesError::Overflow`] if the result does not
    /// fit.
    pub fn round_quotient(
        &self,
        n: u128,
        dp: u32,
        mode: Rounding,
        op: &'static str,
    ) -> Result<Decimal> {
        if dp > MAX_SCALE {
            return Err(TypesError::Inexact { op });
        }
        let q = self.quotient_magnitude(n, dp, mode, op)?;
        to_decimal(q, dp, self.negative && !q.is_zero(), op)
    }

    /// `self / n` rounded once to `dp` decimal places with `mode`, as the
    /// signed count of `10^-dp` units in an `i128` (for example
    /// `round_half_even(basis * n / |Q|)` in cash quanta), without the
    /// 96-bit limit of a `Decimal`.
    ///
    /// # Errors
    ///
    /// [`TypesError::InvalidSpec`] for `n = 0`, and [`TypesError::Overflow`]
    /// if the count does not fit an `i128`.
    pub fn round_quotient_to_units(
        &self,
        n: u128,
        dp: u32,
        mode: Rounding,
        op: &'static str,
    ) -> Result<i128> {
        let q = self.quotient_magnitude(n, dp, mode, op)?;
        to_i128(q, self.negative && !q.is_zero(), op)
    }

    /// The magnitude of `self / n` at `dp` places, rounded once with `mode`.
    fn quotient_magnitude(
        &self,
        n: u128,
        dp: u32,
        mode: Rounding,
        op: &'static str,
    ) -> Result<U768> {
        if n == 0 {
            return Err(TypesError::InvalidSpec {
                field: op,
                reason: "the divisor must be positive",
            });
        }
        // value = magnitude / (n * 10^scale); at dp places the numerator is
        // magnitude * 10^(dp - scale) or the denominator gains 10^(scale - dp).
        let overflow = || TypesError::Overflow { op };
        let (x, d) = if self.scale <= dp {
            (
                self.magnitude
                    .checked_mul_pow10(dp - self.scale)
                    .ok_or_else(overflow)?,
                U768::from_u128(n),
            )
        } else {
            (
                self.magnitude,
                U768::from_u128(n)
                    .checked_mul_pow10(self.scale - dp)
                    .ok_or_else(overflow)?,
            )
        };
        let (mut q, r) = x.div_rem(&d);
        // Compare the remainder with half the divisor: 2r against d.
        let twice = r.checked_add(&r).ok_or_else(overflow)?;
        let inexact = !r.is_zero();
        let away = match mode {
            Rounding::Up => inexact && !self.negative,
            Rounding::Down => inexact && self.negative,
            Rounding::TowardZero => false,
            Rounding::HalfEven => match twice.cmp(&d) {
                Ordering::Greater => true,
                Ordering::Equal => q.0[0] & 1 == 1,
                Ordering::Less => false,
            },
        };
        if away {
            q = q.checked_add_one().ok_or_else(overflow)?;
        }
        Ok(q)
    }

    /// Rounds once to `dp` decimal places with `mode`, as a `Decimal`.
    ///
    /// # Errors
    ///
    /// [`TypesError::Inexact`] if `dp` is above 28, and
    /// [`TypesError::Overflow`] if the rounded value does not fit.
    pub fn round_to_decimal(&self, dp: u32, mode: Rounding, op: &'static str) -> Result<Decimal> {
        if dp > MAX_SCALE {
            return Err(TypesError::Inexact { op });
        }
        let (m, s) = round_to_dp(self.magnitude, self.scale, self.negative, dp, mode, op)?;
        to_decimal(m, s, self.negative, op)
    }

    /// Rounds once to `dp` decimal places with `mode` and returns the count
    /// of `10^-dp` units as an `i128`: the integer conversion of a cash
    /// amount to quanta of `10^-dp`.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] if the count does not fit in an `i128`.
    pub fn round_to_units(&self, dp: u32, mode: Rounding, op: &'static str) -> Result<i128> {
        let (m, s) = round_to_dp(self.magnitude, self.scale, self.negative, dp, mode, op)?;
        // round_to_dp leaves a smaller scale as is; bring it to dp.
        let m = m
            .checked_mul_pow10(dp - s)
            .ok_or(TypesError::Overflow { op })?;
        to_i128(m, self.negative, op)
    }
}

/// `value / unit` when it is a whole number, as a `u128`, computed in wide
/// integers (`m_v * 10^s_u / (m_u * 10^s_v)`), so a quotient beyond a
/// 96-bit `Decimal` mantissa is still exact. `None` if the remainder is not
/// zero.
///
/// # Errors
///
/// [`TypesError::InvalidSpec`] if `value` is negative or `unit` is not
/// positive, and [`TypesError::Overflow`] if the quotient does not fit a
/// `u128`.
pub(crate) fn whole_quotient(
    value: Decimal,
    unit: Decimal,
    op: &'static str,
) -> Result<Option<u128>> {
    if unit <= Decimal::ZERO || value < Decimal::ZERO {
        return Err(TypesError::InvalidSpec {
            field: op,
            reason: "must be a non-negative whole multiple of its unit",
        });
    }
    let overflow = || TypesError::Overflow { op };
    let n = U768::from_u128(value.mantissa().unsigned_abs())
        .checked_mul_pow10(unit.scale())
        .ok_or_else(overflow)?;
    let d = U768::from_u128(unit.mantissa().unsigned_abs())
        .checked_mul_pow10(value.scale())
        .ok_or_else(overflow)?;
    let (q, r) = n.div_rem(&d);
    if !r.is_zero() {
        return Ok(None);
    }
    q.to_u128().map(Some).ok_or_else(overflow)
}

/// `m` without its last `n` digits, `n` above zero, the most significant
/// digit dropped, and whether any digit below that one was not zero.
fn drop_digits(m: U768, n: u32) -> (U768, u64, bool) {
    if let (Some(v), Some(unit)) = (m.to_u128(), 10u128.checked_pow(n)) {
        let rest = v % unit;
        let digit = unit / 10;
        return (
            U768::from_u128(v / unit),
            low_limb(rest / digit),
            rest % digit != 0,
        );
    }
    let (mut q, mut top, mut below) = (m, 0, false);
    for _ in 0..n {
        below |= top != 0;
        (q, top) = q.div_rem_10();
    }
    (q, top, below)
}

/// Rounds `±m / 10^scale` once to `dp` decimal places with `mode`, returning
/// the rounded magnitude at scale `min(scale, dp)`.
pub(crate) fn round_to_dp(
    m: U768,
    scale: u32,
    negative: bool,
    dp: u32,
    mode: Rounding,
    op: &'static str,
) -> Result<(U768, u32)> {
    if scale <= dp {
        return Ok((m, scale));
    }
    let (mut q, top, below) = drop_digits(m, scale - dp);
    let inexact = top != 0 || below;
    let away = match mode {
        Rounding::Up => inexact && !negative,
        Rounding::Down => inexact && negative,
        Rounding::TowardZero => false,
        Rounding::HalfEven => {
            let above_half = top > 5 || (top == 5 && below);
            let at_half = top == 5 && !below;
            above_half || (at_half && q.0[0] & 1 == 1)
        }
    };
    if away {
        q = q.checked_add_one().ok_or(TypesError::Overflow { op })?;
    }
    Ok((q, dp))
}

/// `±m` as an `i128`, including `i128::MIN`.
///
/// # Errors
///
/// [`TypesError::Overflow`] if it does not fit.
pub(crate) fn to_i128(m: U768, negative: bool, op: &'static str) -> Result<i128> {
    let v = m.to_u128().ok_or(TypesError::Overflow { op })?;
    if negative {
        // -2^127 is i128::MIN; anything larger in magnitude overflows.
        0i128
            .checked_sub_unsigned(v)
            .ok_or(TypesError::Overflow { op })
    } else {
        i128::try_from(v).map_err(|_| TypesError::Overflow { op })
    }
}

/// The `Decimal` equal to `±m / 10^scale`, normalized.
///
/// Trailing zeros are stripped first, so a value is rejected only when no
/// `Decimal` equals it.
///
/// # Errors
///
/// - [`TypesError::Overflow`] if the value is out of `Decimal`'s range.
/// - [`TypesError::Inexact`] if it is in range but needs more than 28
///   decimal places or 96 bits of mantissa at its shortest scale.
pub(crate) fn to_decimal(m: U768, scale: u32, negative: bool, op: &'static str) -> Result<Decimal> {
    let mut m = m;
    let mut scale = scale;
    while scale > 0 && !m.is_zero() {
        let (q, r) = m.div_rem_10();
        if r != 0 {
            break;
        }
        m = q;
        scale -= 1;
    }
    if m.is_zero() {
        return Ok(Decimal::ZERO);
    }
    let fits = m
        .to_u128()
        .filter(|v| *v < (1u128 << 96))
        .filter(|_| scale <= MAX_SCALE);
    match fits {
        Some(v) => {
            // v < 2^96 and scale <= 28, so this cannot fail.
            let magnitude = i128::try_from(v).map_err(|_| TypesError::Overflow { op })?;
            let signed = if negative { -magnitude } else { magnitude };
            Decimal::try_from_i128_with_scale(signed, scale)
                .map_err(|_| TypesError::Overflow { op })
                .map(|d| d.normalize())
        }
        None => {
            // Out of range if the integer part alone needs more than 96 bits.
            let ten_s = U768::from_u128(1)
                .checked_mul_pow10(scale)
                .ok_or(TypesError::Overflow { op })?;
            let limit = U768::from_u128(1u128 << 96)
                .checked_mul(&ten_s)
                .ok_or(TypesError::Overflow { op })?;
            if m >= limit {
                Err(TypesError::Overflow { op })
            } else {
                Err(TypesError::Inexact { op })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    /// A decimal from its text (the float literal gate rejects `dec!(1.5)`).
    fn d(s: &str) -> Decimal {
        Decimal::from_str_exact(s).unwrap()
    }

    #[test]
    fn mul_and_compare() {
        let a = U768::from_u128(u128::MAX);
        let sq = a.checked_mul(&a).unwrap();
        assert!(sq > a);
        let b = a.checked_mul_pow10(28).unwrap();
        assert!(b > a);
        let big = U768::from_u128(1 << 127).checked_mul_pow10(78).unwrap();
        assert!(big.checked_mul(&big).is_none());
        assert_eq!(U768::ZERO.checked_mul(&a).unwrap(), U768::ZERO);
    }

    /// The product over every limb, zero or not.
    fn full_mul(a: &U768, b: &U768) -> Option<U768> {
        let mut out = [0u64; LIMBS * 2];
        for i in 0..LIMBS {
            let mut carry = 0u128;
            for j in 0..LIMBS {
                let cur = u128::from(out[i + j]) + u128::from(a.0[i]) * u128::from(b.0[j]) + carry;
                out[i + j] = low_limb(cur);
                carry = cur >> 64;
            }
            out[i + LIMBS] = low_limb(carry);
        }
        let high = out[LIMBS..].iter().any(|l| *l != 0);
        (!high).then(|| U768(std::array::from_fn(|i| out[i])))
    }

    /// Numbers of every width, with zero and full limbs inside: products,
    /// powers of ten and quotients equal those that walk every limb and
    /// every power, overflow included.
    #[test]
    fn short_numbers_multiply_and_divide_as_the_full_width() {
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let mut number = |widest: usize| {
            let used = usize::try_from(next()).unwrap() % (widest + 1);
            let mut limbs = [0u64; LIMBS];
            for l in &mut limbs[..used] {
                *l = match next() % 4 {
                    0 => 0,
                    1 => u64::MAX,
                    _ => next(),
                };
            }
            U768(limbs)
        };
        let (mut fits, mut over) = (0, 0);
        for k in 0..4_000_u32 {
            let (a, b) = (number(LIMBS), number(LIMBS));
            let product = a.checked_mul(&b);
            assert_eq!(product, full_mul(&a, &b), "{a:?} {b:?}");
            if product.is_some() {
                fits += 1;
            } else {
                over += 1;
            }
            let ten = U768::from_u128(10);
            let places = k % 90;
            let slow = (0..places).try_fold(a, |r, _| full_mul(&r, &ten));
            assert_eq!(a.checked_mul_pow10(places), slow, "{a:?} {places}");
            // A divisor below 2^767.
            let d = number(LIMBS - 1);
            if !d.is_zero() {
                let (q, r) = a.div_rem(&d);
                assert!(r < d);
                let back = full_mul(&q, &d).unwrap().checked_add(&r).unwrap();
                assert_eq!(back, a);
            }
        }
        assert!(fits > 1_000 && over > 1_000, "{fits} {over}");
        // Digits dropped at once or one by one, and products that leave a
        // `u128` half way.
        for k in 0..4_000_u32 {
            let m = number(3);
            let n = 1 + k % 45;
            let (mut q, mut top, mut below) = (m, 0, false);
            for _ in 0..n {
                below |= top != 0;
                (q, top) = q.div_rem_10();
            }
            assert_eq!(drop_digits(m, n), (q, top, below), "{m:?} {n}");
            let factors =
                [number(1), number(2), number(1), number(2)].map(|f| f.to_u128().unwrap());
            let whole = factors.iter().fold(U768::from_u128(1), |p, f| {
                full_mul(&p, &U768::from_u128(*f)).unwrap()
            });
            let product = Exact::product(&factors.map(Factor::UInt), "t").unwrap();
            assert_eq!(product.magnitude, whole);
        }
    }

    fn round(x: Decimal, dp: u32, mode: Rounding) -> Decimal {
        Exact::product(&[Factor::Dec(x)], "t")
            .unwrap()
            .round_to_decimal(dp, mode, "t")
            .unwrap()
    }

    fn dec_product(values: &[Decimal]) -> Exact {
        let f: Vec<Factor> = values.iter().map(|v| Factor::Dec(*v)).collect();
        Exact::product(&f, "t").unwrap()
    }

    fn sum_products_exact(terms: &[&[Decimal]], op: &'static str) -> Result<Decimal> {
        let owned: Vec<Vec<Factor>> = terms
            .iter()
            .map(|t| t.iter().map(|v| Factor::Dec(*v)).collect())
            .collect();
        let refs: Vec<&[Factor]> = owned.iter().map(Vec::as_slice).collect();
        Exact::sum_of_products(&refs, op)?.to_decimal(op)
    }

    fn sum_products_round(
        terms: &[&[Decimal]],
        dp: u32,
        mode: Rounding,
        op: &'static str,
    ) -> Result<Decimal> {
        let owned: Vec<Vec<Factor>> = terms
            .iter()
            .map(|t| t.iter().map(|v| Factor::Dec(*v)).collect())
            .collect();
        let refs: Vec<&[Factor]> = owned.iter().map(Vec::as_slice).collect();
        Exact::sum_of_products(&refs, op)?.round_to_decimal(dp, mode, op)
    }

    #[test]
    fn single_rounding_matches_rust_decimal_on_representable_values() {
        use rust_decimal::RoundingStrategy as R;
        let cases = [
            d("1.005"),
            d("-1.005"),
            d("1.015"),
            d("-1.015"),
            d("2.5"),
            d("-2.5"),
            d("3.5"),
            d("0.0049999"),
            d("-0.0050001"),
            d("123.456789"),
            dec!(0),
        ];
        for x in cases {
            for (mode, strategy) in [
                (Rounding::Up, R::ToPositiveInfinity),
                (Rounding::Down, R::ToNegativeInfinity),
                (Rounding::TowardZero, R::ToZero),
                (Rounding::HalfEven, R::MidpointNearestEven),
            ] {
                for dp in [0, 1, 2, 4] {
                    assert_eq!(
                        round(x, dp, mode),
                        x.round_dp_with_strategy(dp, strategy),
                        "{x} dp {dp} {mode:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn product_of_three_is_exact_beyond_28_places() {
        // 0.00000001 * 0.0000000001 * 0.00000000000001 = 1e-32, scale 32.
        let e = dec_product(&[d("0.00000001"), d("0.0000000001"), d("0.00000000000001")]);
        assert_eq!(
            (e.magnitude, e.scale, e.negative),
            (U768::from_u128(1), 32, false)
        );
        // Rounded once to 30 places it is still 1e-32 > 0, so Up gives 1e-30.
        let (r, rs) = round_to_dp(e.magnitude, e.scale, e.negative, 30, Rounding::Up, "t").unwrap();
        assert_eq!((r, rs), (U768::from_u128(1), 30));
        assert!(!dec_product(&[dec!(-2), dec!(3), dec!(-4)]).is_negative());
        let z = dec_product(&[dec!(-2), dec!(0)]);
        assert!(z.is_zero() && !z.is_negative());
    }

    #[test]
    fn to_decimal_strips_zeros_and_classifies() {
        // 9.9999999999999999999999999990 at scale 28 does not fit, but
        // 9.999999999999999999999999999 at scale 27 does.
        let m = U768::from_u128(99_999_999_999_999_999_999_999_999_990);
        assert_eq!(
            to_decimal(m, 28, false, "t").unwrap(),
            d("9.999999999999999999999999999")
        );
        assert_eq!(
            to_decimal(U768::from_u128(1500), 3, true, "t").unwrap(),
            d("-1.5")
        );
        assert_eq!(
            to_decimal(U768::ZERO, 40, false, "t").unwrap(),
            Decimal::ZERO
        );
        // 2^96 at scale 0 is out of range; at scale 1 it is in range but
        // needs 97 bits.
        let two96 = U768::from_u128(1 << 96);
        assert_eq!(
            to_decimal(two96, 0, false, "t"),
            Err(TypesError::Overflow { op: "t" })
        );
        assert_eq!(
            to_decimal(
                two96.checked_mul(&U768::from_u128(3)).unwrap(),
                1,
                false,
                "t"
            ),
            Err(TypesError::Inexact { op: "t" })
        );
        // 1e-29 needs 29 places.
        assert_eq!(
            to_decimal(U768::from_u128(1), 29, false, "t"),
            Err(TypesError::Inexact { op: "t" })
        );
        assert_eq!(
            to_decimal(U768::from_u128((1 << 96) - 1), 0, false, "t").unwrap(),
            Decimal::MAX
        );
    }

    #[test]
    fn sums_of_products_are_exact_and_signed() {
        let t = |terms: &[&[Decimal]]| sum_products_exact(terms, "t").unwrap();
        assert_eq!(t(&[&[d("1.5")], &[d("-2.25")], &[d("0.75")]]), dec!(0));
        assert_eq!(
            t(&[&[d("0.1"), d("0.2")], &[dec!(-1), d("0.03")]]),
            d("-0.01")
        );
        assert_eq!(t(&[&[dec!(-3)], &[dec!(1)]]), dec!(-2));
        assert_eq!(t(&[&[dec!(-3)], &[dec!(5)]]), dec!(2));
        assert_eq!(t(&[]), dec!(0));
        // Intermediates beyond Decimal::MAX, result representable.
        let max = Decimal::MAX;
        assert_eq!(
            t(&[&[dec!(2), max], &[dec!(-1), max], &[dec!(-1)]]),
            max - dec!(1)
        );
        // An exact result that is not a Decimal is reported, not rounded.
        assert_eq!(
            sum_products_exact(&[&[d("0.0000000000000000000000000001"), d("0.1")]], "t"),
            Err(TypesError::Inexact { op: "t" })
        );
    }

    #[test]
    fn sums_of_products_round_once() {
        let r = |x: Decimal, mode| sum_products_round(&[&[x]], 0, mode, "t").unwrap();
        assert_eq!(r(d("-1.5"), Rounding::HalfEven), dec!(-2));
        assert_eq!(r(d("-0.5"), Rounding::HalfEven), dec!(0));
        assert_eq!(r(d("-1.25"), Rounding::Down), dec!(-2));
        assert_eq!(r(d("-1.25"), Rounding::Up), dec!(-1));
        assert_eq!(r(d("-1.25"), Rounding::TowardZero), dec!(-1));
        assert_eq!(r(d("1.25"), Rounding::Up), dec!(2));
        // 1e-32 rounds to zero at 6 places.
        assert_eq!(
            sum_products_round(
                &[&[d("0.0000000000000000000000000001"), d("0.0001")]],
                6,
                Rounding::Up,
                "t"
            )
            .unwrap(),
            d("0.000001")
        );
        assert_eq!(
            sum_products_round(&[&[dec!(1)]], 29, Rounding::Up, "t"),
            Err(TypesError::Inexact { op: "t" })
        );
    }

    /// One step of the test sequence, modulo 2^64 in wide arithmetic.
    fn lcg_step(state: u64) -> u64 {
        let next = u128::from(state) * 6_364_136_223_846_793_005 + 1_442_695_040_888_963_407;
        u64::try_from(next & u128::from(u64::MAX)).unwrap()
    }

    #[test]
    fn sums_of_products_match_decimal_on_small_values() {
        // A fixed linear congruential sequence: no randomness dependency.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = |modulus: i64| {
            state = lcg_step(state);
            i64::try_from(state >> 33).unwrap() % modulus - modulus / 2
        };
        for _ in 0..5_000 {
            let mut terms = Vec::new();
            for _ in 0..4 {
                let a = Decimal::new(next(2_000_001), u32::try_from(next(9) + 4).unwrap());
                let b = Decimal::new(next(2_000_001), u32::try_from(next(9) + 4).unwrap());
                terms.push([a, b]);
            }
            let expected = terms
                .iter()
                .map(|[a, b]| a * b)
                .fold(Decimal::ZERO, |acc, x| acc + x);
            let refs: Vec<&[Decimal]> = terms.iter().map(|t| t.as_slice()).collect();
            assert_eq!(sum_products_exact(&refs, "t").unwrap(), expected);
        }
    }

    #[test]
    fn integer_factors_keep_their_full_range() {
        let e = Exact::product(&[Factor::UInt(u128::MAX), Factor::Int(-1)], "t").unwrap();
        assert!(e.is_negative());
        assert_eq!(
            e.round_to_units(0, Rounding::TowardZero, "t"),
            Err(TypesError::Overflow { op: "t" })
        );
        let e = Exact::product(&[Factor::Int(i128::MIN)], "t").unwrap();
        assert_eq!(
            e.round_to_units(0, Rounding::TowardZero, "t").unwrap(),
            i128::MIN
        );
        let e = Exact::product(&[Factor::Int(i128::MAX)], "t").unwrap();
        assert_eq!(
            e.round_to_units(0, Rounding::TowardZero, "t").unwrap(),
            i128::MAX
        );
    }

    #[test]
    fn quotients_round_once() {
        let q = |x: Decimal, n: u128, dp: u32, mode| {
            dec_product(&[x]).round_quotient(n, dp, mode, "t").unwrap()
        };
        assert_eq!(q(dec!(1), 3, 6, Rounding::HalfEven), d("0.333333"));
        assert_eq!(q(dec!(2), 3, 6, Rounding::HalfEven), d("0.666667"));
        assert_eq!(q(dec!(-2), 3, 6, Rounding::TowardZero), d("-0.666666"));
        assert_eq!(q(dec!(-2), 3, 6, Rounding::Down), d("-0.666667"));
        assert_eq!(q(dec!(-2), 3, 6, Rounding::Up), d("-0.666666"));
        // Ties go to even, in both signs.
        assert_eq!(q(d("0.000005"), 2, 6, Rounding::HalfEven), d("0.000002"));
        assert_eq!(q(d("0.000007"), 2, 6, Rounding::HalfEven), d("0.000004"));
        assert_eq!(q(d("-0.000005"), 2, 6, Rounding::HalfEven), d("-0.000002"));
        // A long scale and a large divisor.
        assert_eq!(
            q(
                d("0.0000000000000000000000000001"),
                1,
                28,
                Rounding::HalfEven
            ),
            d("0.0000000000000000000000000001")
        );
        assert_eq!(
            q(dec!(1000000), 1_000_000_000_000, 6, Rounding::HalfEven),
            d("0.000001")
        );
        assert!(
            dec_product(&[dec!(1)])
                .round_quotient(0, 6, Rounding::Up, "t")
                .is_err()
        );
    }

    #[test]
    fn long_division_matches_u128() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state = lcg_step(state);
            state
        };
        for _ in 0..5_000 {
            let x = (u128::from(next()) << 64) | u128::from(next());
            let d = u128::from(next() >> (next() % 64)).max(1);
            let (q, r) = U768::from_u128(x).div_rem(&U768::from_u128(d));
            assert_eq!((q, r), (U768::from_u128(x / d), U768::from_u128(x % d)));
        }
    }

    #[test]
    fn exact_comparison_and_scaling() {
        let a = dec_product(&[d("0.1")]);
        let b = dec_product(&[d("0.10000")]);
        assert!(a.compare(&b).unwrap().is_eq());
        assert!(dec_product(&[dec!(-1)]).compare(&a).unwrap().is_lt());
        assert!(
            dec_product(&[dec!(-1)])
                .compare(&dec_product(&[dec!(-2)]))
                .unwrap()
                .is_gt()
        );
        let s = a.scaled(Factor::Dec(d("0.75")), "t").unwrap();
        assert_eq!(s.to_decimal("t").unwrap(), d("0.075"));
        let s = a.scaled(Factor::Int(0), "t").unwrap();
        assert!(s.is_zero() && !s.is_negative());
    }

    #[test]
    fn quotient_to_units_matches_exact_integer_division() {
        // Reference: exact i128 / u128 division, rounded by hand.
        fn reference(x: i128, n: u128, mode: Rounding) -> Option<i128> {
            let m = x.unsigned_abs();
            let (q, r) = (m / n, m % n);
            let neg = x < 0;
            let inexact = r != 0;
            // 2r against n, without overflow: r against n - r.
            let twice_cmp = r.cmp(&(n - r));
            let away = match mode {
                Rounding::Up => inexact && !neg,
                Rounding::Down => inexact && neg,
                Rounding::TowardZero => false,
                Rounding::HalfEven => match twice_cmp {
                    Ordering::Greater => true,
                    Ordering::Equal => q % 2 == 1,
                    Ordering::Less => false,
                },
            };
            let q = q + u128::from(away);
            if neg {
                0i128.checked_sub_unsigned(q)
            } else {
                i128::try_from(q).ok()
            }
        }
        let mut state = 0x0123_4567_89ab_cdefu64;
        let mut next = || {
            state = lcg_step(state);
            state
        };
        let extremes = [i128::MIN, i128::MIN + 1, -1, 0, 1, i128::MAX - 1, i128::MAX];
        for i in 0..4_000 {
            let x = if i % 10 == 0 {
                extremes[(next() % 7) as usize]
            } else {
                ((i128::from(next()) << 64) | i128::from(next())) >> (next() % 120)
            };
            let n = match next() % 4 {
                0 => 1,
                1 => 2,
                2 => u128::from(next() % 1000 + 1),
                _ => ((u128::from(next()) << 64) | u128::from(next())) >> (next() % 127),
            }
            .max(1);
            for mode in [
                Rounding::Up,
                Rounding::Down,
                Rounding::TowardZero,
                Rounding::HalfEven,
            ] {
                let got = Exact::product(&[Factor::Int(x)], "t")
                    .unwrap()
                    .round_quotient_to_units(n, 0, mode, "t")
                    .ok();
                assert_eq!(got, reference(x, n, mode), "{x} / {n} {mode:?}");
            }
        }
    }
}
