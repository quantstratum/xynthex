//! Seeded random streams and their distributions (CORE 6).
//!
//! Every draw in a run comes from a [`Stream`] identified by a
//! [`StreamKey`]. A stream is a pure function of the run seed and its key:
//! it never depends on creation order, or on whether other streams exist
//! or were drawn from, so adding an agent never changes another agent's
//! draws (CORE 6.2, CORE 9 item 7).
//!
//! Distinct keys are not promised distinct streams: an 80-bit key is
//! folded into a 64-bit seed, so two keys could in principle collide. The
//! required property is independence from other streams' creation and
//! consumption; the tests check it, and check that the fixture keys give
//! distinct streams.
//!
//! # Derivation (CORE 6.1)
//!
//! A specification of this crate, in the style of fauxchange's
//! `SplitMix64::keyed` (not a bit for bit copy of it: fauxchange folds
//! string keys, this folds the numeric key fields):
//!
//! 1. `acc = mix64(run_seed ^ domain)`, with `domain` the `u16` widened to
//!    `u64`;
//! 2. `acc = mix64(acc ^ fnv1a_64(owner as 4 little endian bytes))`;
//! 3. `seed = mix64(acc ^ fnv1a_64(index as 4 little endian bytes))`;
//! 4. a [`SplitMix64`] started at `seed` gives four outputs, in order the
//!    state words `s[0]` to `s[3]` of the stream's [`Xoshiro256PlusPlus`]
//!    (the authors' reference seeding).
//!
//! [`fnv1a_64`], [`mix64`] and [`SplitMix64`] themselves are copied from
//! fauxchange (see [`splitmix`]). The domain numbers are in [`Domain`].
//!
//! # Distributions
//!
//! Each call consumes a fixed number of raw outputs and keeps no other
//! state, so a snapshot of the generator is the whole state of a stream.
//! Built only on `libm` and correctly rounded IEEE operations, so a draw
//! has the same bits on every target:
//!
//! | Call | Raw outputs | Value |
//! |---|---|---|
//! | [`Stream::unit`] | 1 | `(x >> 11) / 2^53`, in `[0, 1 - 2^-53]` |
//! | [`Stream::open_unit`] | 1 | `((x >> 12) + 1/2) / 2^52`, in `[2^-53, 1 - 2^-53]` |
//! | [`Stream::exponential`] | 1 | `-libm::log(open_unit) / rate` |
//! | [`Stream::standard_normal`] | 2 | Box-Muller, below |
//! | [`Stream::poisson_gap`] | 1 | as [`Stream::exponential`] |
//!
//! Every step of `unit` and `open_unit` is exact (at most 53 significant
//! bits, divided by a power of two), so neither can round to 0 or 1 where
//! the interval excludes them.
//!
//! **Box-Muller**, one sample per call: `u1 = open_unit()` (first output,
//! the radius), then `u2 = unit()` (second output, the angle), and the
//! result is `sqrt(-2 * libm::log(u1)) * libm::cos(TAU * u2)` with `TAU` the
//! `f64` constant `core::f64::consts::TAU`. The second sample of the pair
//! (`sin`) is discarded, never cached.
//!
//! All outputs are finite: `u1 >= 2^-53` bounds the radius by
//! `sqrt(106 ln 2) < 8.6`, and [`Rate`] bounds the exponential by
//! `53 ln 2 / 10^-9 < 3.7e10`.
//!
//! Neither `rand` nor `rand_distr` is involved, so the values do not
//! depend on their versions.

pub mod splitmix;
mod xoshiro;

use core::f64::consts::TAU;

use rust_decimal::Decimal;

pub use splitmix::{SplitMix64, fnv1a_64, mix64};
pub use xoshiro::{Xoshiro256PlusPlus, ZeroState};

/// `2^53`: the scale of the 53-bit fraction of [`Stream::unit`].
const SCALE_53: f64 = 9_007_199_254_740_992.0;

/// `2^52`: the scale of the 52-bit fraction of [`Stream::open_unit`].
const SCALE_52: f64 = 4_503_599_627_370_496.0;

/// Stream domains (CORE 6.2). The numbers are part of the replay identity:
/// never renumber one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Domain(pub u16);

impl Domain {
    /// 1: an agent's own strategy (`cx.rng()`), owner: agent id.
    pub const AGENT: Self = Self(1);
    /// 2: inbound latency, owner: agent id.
    pub const LAT_IN: Self = Self(2);
    /// 3: outbound latency, owner: agent id.
    pub const LAT_OUT: Self = Self(3);
    /// 4: market data latency of a feed, owner: feed id.
    pub const LAT_MD: Self = Self(4);
    /// 5: information noise for informed traders, owner: agent id.
    pub const INFO: Self = Self(5);
    /// 6: the fundamental process, owner: process id.
    pub const FUNDAMENTAL: Self = Self(6);
    /// 7: scenario generation, owner: 0.
    pub const SCENARIO: Self = Self(7);
}

/// Identity of a stream: `(domain, owner, index)` (CORE 6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamKey {
    /// What the stream is for.
    pub domain: Domain,
    /// Who owns it: an agent, feed or process id.
    pub owner: u32,
    /// Which of the owner's streams in that domain.
    pub index: u32,
}

impl StreamKey {
    /// A key.
    #[must_use]
    pub const fn new(domain: Domain, owner: u32, index: u32) -> Self {
        Self {
            domain,
            owner,
            index,
        }
    }

    /// The stream seed of this key under `run_seed` (steps 1 to 3 of the
    /// [derivation](self#derivation-core-61)).
    #[must_use]
    pub fn stream_seed(&self, run_seed: u64) -> u64 {
        let acc = mix64(run_seed ^ u64::from(self.domain.0));
        let acc = mix64(acc ^ fnv1a_64(&self.owner.to_le_bytes()));
        mix64(acc ^ fnv1a_64(&self.index.to_le_bytes()))
    }
}

/// A distribution parameter or a snapshot that cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RngError {
    /// A rate that is not in `(0, 10^9]` with at most 9 decimals.
    #[error("rate must be in (0, 1e9] with at most 9 decimals")]
    InvalidRate,
    /// A snapshot of the wrong length.
    #[error("a stream snapshot has {expected} bytes, found {found}")]
    SnapshotLength {
        /// [`Stream::SNAPSHOT_LEN`].
        expected: usize,
        /// Length given.
        found: usize,
    },
    /// A snapshot format this version does not read.
    #[error("unknown stream snapshot version {0}")]
    SnapshotVersion(u8),
    /// The all-zero generator state, which no stream reaches.
    #[error("the all-zero generator state is not a stream state")]
    ZeroState,
}

/// A rate (events per unit of time) for [`Stream::exponential`] and
/// [`Stream::poisson_gap`]. It enters as a `Decimal`, as manifest
/// parameters do, and is converted once to the nearest `f64` (ties to
/// even), the CORE 8.5 boundary rule.
///
/// The domain `(0, 10^9]` with at most 9 decimals (so at least `10^-9`)
/// keeps every draw finite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    decimal: Decimal,
    value: f64,
}

impl Rate {
    /// Largest accepted rate.
    pub const MAX: Decimal = Decimal::from_parts(1_000_000_000, 0, 0, false, 0);

    /// Most decimals accepted (after removing trailing zeros).
    pub const MAX_SCALE: u32 = 9;

    /// A validated rate.
    ///
    /// # Errors
    ///
    /// [`RngError::InvalidRate`] unless `0 < rate <= 10^9` with at most 9
    /// decimals.
    pub fn new(rate: Decimal) -> Result<Self, RngError> {
        let rate = rate.normalize();
        if rate <= Decimal::ZERO || rate > Self::MAX || rate.scale() > Self::MAX_SCALE {
            return Err(RngError::InvalidRate);
        }
        // In range: 0 < mantissa <= 10^18 < 2^60, scale <= 9.
        let mantissa = u64::try_from(rate.mantissa()).map_err(|_| RngError::InvalidRate)?;
        Ok(Self {
            decimal: rate,
            value: nearest_f64(mantissa, rate.scale()),
        })
    }

    /// The rate as given (normalized).
    #[must_use]
    pub fn decimal(&self) -> Decimal {
        self.decimal
    }

    /// The nearest `f64` to the rate.
    #[must_use]
    pub fn value(&self) -> f64 {
        self.value
    }
}

/// One seeded stream: a [`Xoshiro256PlusPlus`] and the distributions on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    key: StreamKey,
    generator: Xoshiro256PlusPlus,
}

impl Stream {
    /// Length of [`Stream::snapshot`]: one version byte and the four state
    /// words, little endian.
    pub const SNAPSHOT_LEN: usize = 33;

    /// Version byte of the snapshot format.
    pub const SNAPSHOT_VERSION: u8 = 1;

    /// The stream of `key` under `run_seed`.
    #[must_use]
    pub fn new(run_seed: u64, key: StreamKey) -> Self {
        let mut seeder = SplitMix64::new(key.stream_seed(run_seed));
        let mut state = [0; 4];
        for word in &mut state {
            *word = seeder.next_u64();
        }
        // Four consecutive SplitMix64 outputs are four images of distinct
        // states under the bijection mix64, so at most one of them is 0.
        let generator = Xoshiro256PlusPlus::from_state(state)
            .unwrap_or_else(|ZeroState| unreachable!("SplitMix64 outputs are never all zero"));
        Self { key, generator }
    }

    /// The key of this stream.
    #[must_use]
    pub fn key(&self) -> StreamKey {
        self.key
    }

    /// The generator state: the whole state of the stream.
    #[must_use]
    pub fn state(&self) -> [u64; 4] {
        self.generator.state()
    }

    /// The whole stream state as bytes: version, then `s[0]` to `s[3]`
    /// little endian.
    #[must_use]
    pub fn snapshot(&self) -> [u8; Self::SNAPSHOT_LEN] {
        let mut bytes = [0; Self::SNAPSHOT_LEN];
        bytes[0] = Self::SNAPSHOT_VERSION;
        for (i, word) in self.state().iter().enumerate() {
            bytes[1 + 8 * i..9 + 8 * i].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    /// A stream of `key` restored from [`Stream::snapshot`] bytes.
    ///
    /// # Errors
    ///
    /// [`RngError::SnapshotLength`], [`RngError::SnapshotVersion`] or
    /// [`RngError::ZeroState`]; nothing is built then.
    pub fn from_snapshot(key: StreamKey, bytes: &[u8]) -> Result<Self, RngError> {
        if bytes.len() != Self::SNAPSHOT_LEN {
            return Err(RngError::SnapshotLength {
                expected: Self::SNAPSHOT_LEN,
                found: bytes.len(),
            });
        }
        if bytes[0] != Self::SNAPSHOT_VERSION {
            return Err(RngError::SnapshotVersion(bytes[0]));
        }
        let mut state = [0; 4];
        for (i, word) in state.iter_mut().enumerate() {
            let mut le = [0; 8];
            le.copy_from_slice(&bytes[1 + 8 * i..9 + 8 * i]);
            *word = u64::from_le_bytes(le);
        }
        let generator =
            Xoshiro256PlusPlus::from_state(state).map_err(|ZeroState| RngError::ZeroState)?;
        Ok(Self { key, generator })
    }

    /// Restores this stream in place from [`Stream::snapshot`] bytes. The
    /// bytes are fully validated first: on error the stream is unchanged.
    ///
    /// # Errors
    ///
    /// As [`Stream::from_snapshot`].
    pub fn restore(&mut self, bytes: &[u8]) -> Result<(), RngError> {
        *self = Self::from_snapshot(self.key, bytes)?;
        Ok(())
    }

    /// The next raw 64-bit output.
    pub fn next_u64(&mut self) -> u64 {
        self.generator.next_u64()
    }

    /// Uniform in `[0, 1)`: `(x >> 11) / 2^53`, at most `1 - 2^-53`.
    pub fn unit(&mut self) -> f64 {
        unit_of(self.next_u64())
    }

    /// Uniform in `(0, 1)`: `((x >> 12) + 1/2) / 2^52`, in
    /// `[2^-53, 1 - 2^-53]`. fauxchange's `(k + 1) / (2^53 + 1)` is not
    /// used: `2^53 + 1` rounds to `2^53`, so it can return 1.
    pub fn open_unit(&mut self) -> f64 {
        open_unit_of(self.next_u64())
    }

    /// Exponential with `rate`, by inversion: `-libm::log(open_unit) /
    /// rate`, finite and positive.
    pub fn exponential(&mut self, rate: Rate) -> f64 {
        -libm::log(self.open_unit()) / rate.value()
    }

    /// Standard normal by Box-Muller (see the [module docs](self)): two
    /// raw outputs, one sample.
    pub fn standard_normal(&mut self) -> f64 {
        let u1 = self.open_unit();
        let u2 = self.unit();
        (-2.0 * libm::log(u1)).sqrt() * libm::cos(TAU * u2)
    }

    /// The gap to the next arrival of a Poisson process with `rate`: an
    /// exponential draw.
    pub fn poisson_gap(&mut self, rate: Rate) -> f64 {
        self.exponential(rate)
    }
}

/// [`Stream::unit`] of one raw output. Exact: a 53-bit integer converts to
/// `f64` without rounding, and the division is by a power of two.
fn unit_of(bits: u64) -> f64 {
    ((bits >> 11) as f64) / SCALE_53
}

/// [`Stream::open_unit`] of one raw output. Exact: `k + 1/2` with `k` below
/// `2^52` has at most 53 significant bits.
fn open_unit_of(bits: u64) -> f64 {
    (((bits >> 12) as f64) + 0.5) / SCALE_52
}

/// The `f64` nearest to `mantissa / 10^scale` (ties to even), for
/// `0 < mantissa < 2^64` and `scale <= 9`, from the exact quotient. The
/// result is a normal number (`10^-9 <= value < 2^64`).
pub(crate) fn nearest_f64(mantissa: u64, scale: u32) -> f64 {
    let denominator = 10_u128.pow(scale);
    let mantissa_bits = 64 - mantissa.leading_zeros();
    let denominator_bits = 128 - denominator.leading_zeros();
    // Shift so the quotient has at least 55 bits (53 kept, a rounding bit
    // and room for the sticky remainder). The shifted numerator has at most
    // 55 + 30 + 1 bits, well inside u128.
    let shift = (55 + denominator_bits).saturating_sub(mantissa_bits);
    let numerator = u128::from(mantissa) << shift;
    let quotient = numerator / denominator;
    let sticky = !numerator.is_multiple_of(denominator);
    // Keep the top 53 bits of the quotient.
    let quotient_bits = 128 - quotient.leading_zeros();
    let drop = quotient_bits - 53;
    let mut kept = quotient >> drop;
    let rest = quotient & ((1_u128 << drop) - 1);
    let half = 1_u128 << (drop - 1);
    let round_up = rest > half || (rest == half && (sticky || kept & 1 == 1));
    let mut exponent = i64::from(drop) - i64::from(shift);
    if round_up {
        kept += 1;
        if kept == 1 << 53 {
            kept >>= 1;
            exponent += 1;
        }
    }
    // value = kept * 2^exponent with 2^52 <= kept < 2^53.
    let biased =
        u64::try_from(exponent + 52 + 1023).unwrap_or_else(|_| unreachable!("normal range"));
    let fraction =
        u64::try_from(kept).unwrap_or_else(|_| unreachable!("53 bits")) & ((1 << 52) - 1);
    f64::from_bits((biased << 52) | fraction)
}

#[cfg(test)]
mod tests {
    use super::{SCALE_52, SCALE_53, nearest_f64, open_unit_of, unit_of};

    #[test]
    fn unit_interval_edges() {
        assert_eq!(unit_of(0), 0.0);
        assert_eq!(unit_of(u64::MAX), 1.0 - 1.0 / SCALE_53);
        assert!(unit_of(u64::MAX) < 1.0);
    }

    #[test]
    fn open_unit_interval_edges() {
        assert_eq!(open_unit_of(0), 0.5 / SCALE_52);
        assert_eq!(open_unit_of(0), 1.0 / SCALE_53);
        assert!(open_unit_of(0) > 0.0);
        assert_eq!(open_unit_of(u64::MAX), 1.0 - 0.5 / SCALE_52);
        assert!(open_unit_of(u64::MAX) < 1.0);
    }

    /// The conversion agrees with exactly representable values and with
    /// correctly rounded decimal parsing (Rust's `str::parse::<f64>` is
    /// correctly rounded).
    #[test]
    fn nearest_f64_is_correctly_rounded() {
        let cases: [(u64, u32, &str); 9] = [
            (1, 0, "1"),
            (25, 2, "0.25"),
            (1, 9, "0.000000001"),
            (1_000_000_000, 0, "1000000000"),
            (1, 1, "0.1"),
            (3, 1, "0.3"),
            (123_456_789_123_456_789, 9, "123456789.123456789"),
            (999_999_999_999_999_999, 9, "999999999.999999999"),
            (u64::MAX, 0, "18446744073709551615"),
        ];
        for (mantissa, scale, text) in cases {
            let expected: f64 = text.parse().expect("number");
            assert_eq!(
                nearest_f64(mantissa, scale).to_bits(),
                expected.to_bits(),
                "{text}"
            );
        }
        // A sweep against the parser: 5 000 mantissas below 2^60 at every
        // scale.
        let mut source = super::SplitMix64::new(8_5);
        for scale in 0..=9_u32 {
            for _ in 0..5_000 {
                let mantissa = (source.next_u64() >> 4) | 1;
                let text = if scale == 0 {
                    mantissa.to_string()
                } else {
                    let digits = format!("{mantissa:0>width$}", width = scale as usize + 1);
                    let (int, frac) = digits.split_at(digits.len() - scale as usize);
                    format!("{int}.{frac}")
                };
                let expected: f64 = text.parse().expect("number");
                assert_eq!(
                    nearest_f64(mantissa, scale).to_bits(),
                    expected.to_bits(),
                    "{text}"
                );
            }
        }
    }
}
