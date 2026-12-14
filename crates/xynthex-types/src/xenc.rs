//! `xenc/1`, the canonical encoding of every taped record (CORE 10.1).
//!
//! The encoding is defined here, not by a serializer library:
//!
//! - integers are fixed-width little endian;
//! - `bool` and the flag of an `Option` are one byte, `0` or `1` only;
//! - an enum is a `u16` tag followed by its payload; tags are append-only;
//! - a sequence is a `u32` element count followed by the elements;
//! - a string is a `u32` byte length followed by UTF-8;
//! - there are no maps, only [`SortedVec`]s, strictly increasing;
//! - a [`Decimal`] is its scale (`u8`, at most 28) followed by its signed
//!   mantissa (`i128`, magnitude below `2^96`). The scale is part of the
//!   value: `1.0` and `1.00` encode differently, since the scale of a
//!   published value is significant. Zero keeps its scale and has no sign:
//!   `-0.00` encodes as `0.00`;
//! - there is no `f64`.
//!
//! This module does no IO and no hashing; framing, checksums and hashes
//! belong to `xynthex-tape`.
//!
//! # Decoding
//!
//! Decoding is strict and total: it never panics, it rejects every byte
//! string that is not the canonical encoding of a value, and
//! [`from_bytes`] rejects trailing bytes. Hostile lengths cannot exhaust
//! memory:
//!
//! - a sequence of `n` elements needs at least `n * MIN_SIZE` more bytes,
//!   checked before anything is allocated;
//! - every allocation is charged to a budget of 16 times the input length
//!   plus 4 KiB, so empty or nested elements cannot amplify a small input
//!   into a large allocation;
//! - nesting is limited to [`MAX_DEPTH`] levels.

use crate::ids::{
    AccountId, AgentId, ClOrdId, ExecId, FeeScheduleId, FeedId, InstrumentId, OrderId, Seq,
    SessionId, TradeId,
};
use crate::instrument::AssetCode;
use crate::time::{SimDuration, SimTime};
use crate::units::{BaseQ, CashQ, Lots, PosLots, Ticks};
use rust_decimal::Decimal;

/// The `xenc` version this module implements.
pub const XENC_VERSION: u16 = 1;

/// The deepest nesting of sequences and options a decoder accepts.
pub const MAX_DEPTH: u32 = 32;

/// The largest decimal scale (`rust_decimal`).
const MAX_SCALE: u8 = 28;

/// `2^96`: the bound of a decimal mantissa's magnitude.
const MANTISSA_BOUND: u128 = 1 << 96;

/// Errors of `xenc` encoding and decoding.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum XencError {
    /// The input ends inside a value.
    #[error("unexpected end of input: {needed} bytes needed, {remaining} remain")]
    UnexpectedEnd {
        /// Bytes the value needs.
        needed: usize,
        /// Bytes left.
        remaining: usize,
    },
    /// Bytes are left after the value.
    #[error("{count} trailing bytes after the value")]
    TrailingBytes {
        /// How many.
        count: usize,
    },
    /// A one-byte flag is not `0` or `1`.
    #[error("invalid {what} byte {value}")]
    InvalidFlag {
        /// The flag (`bool` or `option`).
        what: &'static str,
        /// The byte read.
        value: u8,
    },
    /// A string is not UTF-8.
    #[error("a string is not valid UTF-8")]
    InvalidUtf8,
    /// An enum tag is not defined.
    #[error("unknown {what} tag {tag}")]
    UnknownTag {
        /// The enum.
        what: &'static str,
        /// The tag read.
        tag: u16,
    },
    /// A sequence length cannot fit the remaining input, or its allocation
    /// passes the decode budget.
    #[error("a sequence of {len} elements does not fit the input or the decode budget")]
    LengthOverBudget {
        /// The length read.
        len: u32,
    },
    /// Nesting passes [`MAX_DEPTH`].
    #[error("nesting deeper than {MAX_DEPTH} levels")]
    TooDeep,
    /// A sorted sequence is not strictly increasing.
    #[error("a sorted sequence is not strictly increasing")]
    NotSorted,
    /// A sequence or string is longer than `u32::MAX`.
    #[error("a sequence or string is longer than u32::MAX")]
    TooLong,
    /// A value breaks its type's rule.
    #[error("invalid {what}")]
    Invalid {
        /// The rule.
        what: &'static str,
    },
}

type Result<T> = core::result::Result<T, XencError>;

/// A type with a canonical `xenc` encoding.
pub trait Encode {
    /// Appends the encoding of `self` to `out`.
    ///
    /// # Errors
    ///
    /// [`XencError::TooLong`] for a sequence or string longer than
    /// `u32::MAX`.
    fn encode(&self, out: &mut Vec<u8>) -> Result<()>;
}

/// A type decodable from its canonical `xenc` encoding.
pub trait Decode: Sized {
    /// The fewest bytes one value encodes to.
    const MIN_SIZE: usize;

    /// Decodes one value.
    ///
    /// # Errors
    ///
    /// Any [`XencError`] for input that is not a canonical encoding.
    fn decode(d: &mut Decoder<'_>) -> Result<Self>;
}

/// The encoding of `value`.
///
/// # Errors
///
/// As [`Encode::encode`].
pub fn to_bytes<T: Encode + ?Sized>(value: &T) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    value.encode(&mut out)?;
    Ok(out)
}

/// Decodes exactly one value from `bytes`.
///
/// # Errors
///
/// As [`Decode::decode`], and [`XencError::TrailingBytes`] if bytes are
/// left.
pub fn from_bytes<T: Decode>(bytes: &[u8]) -> Result<T> {
    let mut d = Decoder::new(bytes);
    let value = T::decode(&mut d)?;
    d.finish()?;
    Ok(value)
}

/// A strict decoder over a byte slice.
#[derive(Debug)]
pub struct Decoder<'a> {
    bytes: &'a [u8],
    pos: usize,
    budget: usize,
    depth: u32,
}

impl<'a> Decoder<'a> {
    /// A decoder at the start of `bytes`.
    #[must_use]
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            budget: bytes.len().saturating_mul(16).saturating_add(4096),
            depth: 0,
        }
    }

    /// Bytes not yet read.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    /// Checks that every byte was read.
    ///
    /// # Errors
    ///
    /// [`XencError::TrailingBytes`].
    pub fn finish(&self) -> Result<()> {
        match self.remaining() {
            0 => Ok(()),
            count => Err(XencError::TrailingBytes { count }),
        }
    }

    /// The next `n` bytes.
    ///
    /// # Errors
    ///
    /// [`XencError::UnexpectedEnd`].
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let remaining = self.remaining();
        if n > remaining {
            return Err(XencError::UnexpectedEnd {
                needed: n,
                remaining,
            });
        }
        let start = self.pos;
        self.pos = start.saturating_add(n);
        Ok(&self.bytes[start..self.pos])
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    /// An enum tag.
    ///
    /// # Errors
    ///
    /// [`XencError::UnexpectedEnd`].
    pub fn tag(&mut self) -> Result<u16> {
        u16::decode(self)
    }

    /// Reads a sequence length for elements of at least `min_size` bytes and
    /// `elem_size` bytes in memory, and charges its allocation to the
    /// decode budget. Public so that codecs built on this decoder (the core
    /// checkpoint's) share the same bound.
    ///
    /// # Errors
    ///
    /// [`XencError::LengthOverBudget`] when the elements cannot fit the
    /// bytes left or the budget; [`XencError::UnexpectedEnd`].
    pub fn seq_len(&mut self, min_size: usize, elem_size: usize) -> Result<usize> {
        let len = u32::decode(self)?;
        let over = || XencError::LengthOverBudget { len };
        let n = usize::try_from(len).map_err(|_| over())?;
        if n > self.remaining() / min_size.max(1) {
            return Err(over());
        }
        // Charge at least one byte per element, so zero-sized elements are
        // bounded too.
        let cost = n.checked_mul(elem_size.max(1)).ok_or_else(over)?;
        self.budget = self.budget.checked_sub(cost).ok_or_else(over)?;
        Ok(n)
    }

    fn enter(&mut self) -> Result<()> {
        if self.depth >= MAX_DEPTH {
            return Err(XencError::TooDeep);
        }
        self.depth = self.depth.saturating_add(1);
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }
}

/// Writes an enum tag.
pub fn put_tag(out: &mut Vec<u8>, tag: u16) {
    out.extend_from_slice(&tag.to_le_bytes());
}

fn put_len(out: &mut Vec<u8>, len: usize) -> Result<()> {
    let len = u32::try_from(len).map_err(|_| XencError::TooLong)?;
    out.extend_from_slice(&len.to_le_bytes());
    Ok(())
}

macro_rules! int {
    ($($t:ty),*) => {$(
        impl Encode for $t {
            fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
                out.extend_from_slice(&self.to_le_bytes());
                Ok(())
            }
        }
        impl Decode for $t {
            const MIN_SIZE: usize = core::mem::size_of::<$t>();
            fn decode(d: &mut Decoder<'_>) -> Result<Self> {
                Ok(<$t>::from_le_bytes(d.array()?))
            }
        }
    )*};
}
int!(u8, u16, u32, u64, u128, i8, i16, i32, i64, i128);

impl Encode for bool {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.push(u8::from(*self));
        Ok(())
    }
}
impl Decode for bool {
    const MIN_SIZE: usize = 1;
    fn decode(d: &mut Decoder<'_>) -> Result<Self> {
        match u8::decode(d)? {
            0 => Ok(false),
            1 => Ok(true),
            value => Err(XencError::InvalidFlag {
                what: "bool",
                value,
            }),
        }
    }
}

impl<const N: usize> Encode for [u8; N] {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(self);
        Ok(())
    }
}
impl<const N: usize> Decode for [u8; N] {
    const MIN_SIZE: usize = N;
    fn decode(d: &mut Decoder<'_>) -> Result<Self> {
        d.array()
    }
}

impl Encode for str {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_len(out, self.len())?;
        out.extend_from_slice(self.as_bytes());
        Ok(())
    }
}
impl Encode for String {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.as_str().encode(out)
    }
}
impl Decode for String {
    const MIN_SIZE: usize = 4;
    fn decode(d: &mut Decoder<'_>) -> Result<Self> {
        let n = d.seq_len(1, 1)?;
        let raw = d.take(n)?;
        core::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| XencError::InvalidUtf8)
    }
}

impl<T: Encode> Encode for Option<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            None => {
                out.push(0);
                Ok(())
            }
            Some(v) => {
                out.push(1);
                v.encode(out)
            }
        }
    }
}
impl<T: Decode> Decode for Option<T> {
    const MIN_SIZE: usize = 1;
    fn decode(d: &mut Decoder<'_>) -> Result<Self> {
        match u8::decode(d)? {
            0 => Ok(None),
            1 => {
                d.enter()?;
                let v = T::decode(d);
                d.leave();
                v.map(Some)
            }
            value => Err(XencError::InvalidFlag {
                what: "option",
                value,
            }),
        }
    }
}

impl<T: Encode> Encode for [T] {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_len(out, self.len())?;
        self.iter().try_for_each(|v| v.encode(out))
    }
}
impl<T: Encode> Encode for Vec<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.as_slice().encode(out)
    }
}
impl<T: Decode> Decode for Vec<T> {
    const MIN_SIZE: usize = 4;
    fn decode(d: &mut Decoder<'_>) -> Result<Self> {
        let n = d.seq_len(T::MIN_SIZE, core::mem::size_of::<T>())?;
        d.enter()?;
        let mut out = Vec::with_capacity(n);
        let mut result = Ok(());
        for _ in 0..n {
            match T::decode(d) {
                Ok(v) => out.push(v),
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        d.leave();
        result.map(|()| out)
    }
}

/// A sequence in strictly increasing order: the `xenc` replacement for a
/// map or a set.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SortedVec<T>(Vec<T>);

impl<T: Ord> SortedVec<T> {
    /// Wraps `items`, which must be strictly increasing.
    ///
    /// # Errors
    ///
    /// [`XencError::NotSorted`] otherwise.
    pub fn new(items: Vec<T>) -> Result<Self> {
        if items.windows(2).all(|w| w[0] < w[1]) {
            Ok(Self(items))
        } else {
            Err(XencError::NotSorted)
        }
    }

    /// Sorts `items`.
    ///
    /// # Errors
    ///
    /// [`XencError::NotSorted`] if two items are equal.
    pub fn from_unsorted(mut items: Vec<T>) -> Result<Self> {
        items.sort();
        Self::new(items)
    }
}

impl<T> SortedVec<T> {
    /// The items, in order.
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        &self.0
    }

    /// The items, in order.
    #[must_use]
    pub fn into_inner(self) -> Vec<T> {
        self.0
    }
}

impl<T: Encode> Encode for SortedVec<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.0.encode(out)
    }
}
impl<T: Decode + Ord> Decode for SortedVec<T> {
    const MIN_SIZE: usize = 4;
    fn decode(d: &mut Decoder<'_>) -> Result<Self> {
        Self::new(Vec::decode(d)?)
    }
}

macro_rules! tuple {
    ($($n:tt $t:ident),*) => {
        impl<$($t: Encode),*> Encode for ($($t,)*) {
            fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
                $(self.$n.encode(out)?;)*
                Ok(())
            }
        }
        impl<$($t: Decode),*> Decode for ($($t,)*) {
            const MIN_SIZE: usize = 0 $(+ $t::MIN_SIZE)*;
            fn decode(d: &mut Decoder<'_>) -> Result<Self> {
                Ok(($($t::decode(d)?,)*))
            }
        }
    };
}
tuple!(0 A, 1 B);
tuple!(0 A, 1 B, 2 C);
tuple!(0 A, 1 B, 2 C, 3 D);

impl Encode for Decimal {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        // scale() <= 28, so the conversion never fails.
        let scale = u8::try_from(self.scale()).map_err(|_| XencError::Invalid {
            what: "decimal scale",
        })?;
        scale.encode(out)?;
        // The mantissa of zero is 0 whatever the sign flag.
        self.mantissa().encode(out)
    }
}
impl Decode for Decimal {
    const MIN_SIZE: usize = 17;
    fn decode(d: &mut Decoder<'_>) -> Result<Self> {
        let scale = u8::decode(d)?;
        let mantissa = i128::decode(d)?;
        if scale > MAX_SCALE {
            return Err(XencError::Invalid {
                what: "decimal scale",
            });
        }
        if mantissa.unsigned_abs() >= MANTISSA_BOUND {
            return Err(XencError::Invalid {
                what: "decimal mantissa",
            });
        }
        Decimal::try_from_i128_with_scale(mantissa, u32::from(scale)).map_err(|_| {
            XencError::Invalid {
                what: "decimal mantissa",
            }
        })
    }
}

macro_rules! newtype {
    ($($t:ty => $inner:ty),*) => {$(
        impl Encode for $t {
            fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
                self.0.encode(out)
            }
        }
        impl Decode for $t {
            const MIN_SIZE: usize = <$inner as Decode>::MIN_SIZE;
            fn decode(d: &mut Decoder<'_>) -> Result<Self> {
                Ok(Self(<$inner>::decode(d)?))
            }
        }
    )*};
}
newtype!(
    Seq => u64, AgentId => u32, AccountId => u32, SessionId => u32, InstrumentId => u32,
    OrderId => u64, ClOrdId => u64, TradeId => u64, FeedId => u32, FeeScheduleId => u32,
    SimTime => u64, SimDuration => u64, Ticks => u128, Lots => u64, PosLots => i64,
    CashQ => i128, BaseQ => i128
);

impl Encode for ExecId {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.seq.encode(out)?;
        self.index.encode(out)
    }
}
impl Decode for ExecId {
    const MIN_SIZE: usize = 12;
    fn decode(d: &mut Decoder<'_>) -> Result<Self> {
        Ok(Self {
            seq: Seq::decode(d)?,
            index: u32::decode(d)?,
        })
    }
}

impl Encode for AssetCode {
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.as_str().encode(out)
    }
}
impl Decode for AssetCode {
    const MIN_SIZE: usize = 5;
    fn decode(d: &mut Decoder<'_>) -> Result<Self> {
        let code = String::decode(d)?;
        Self::new(&code).map_err(|_| XencError::Invalid { what: "asset code" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn round_trip<T: Encode + Decode + PartialEq + core::fmt::Debug>(v: &T) -> String {
        let bytes = to_bytes(v).unwrap();
        assert_eq!(&from_bytes::<T>(&bytes).unwrap(), v);
        hex(&bytes)
    }

    #[test]
    fn golden_vectors() {
        assert_eq!(round_trip(&0x0102_u16), "0201");
        assert_eq!(round_trip(&-2_i64), "feffffffffffffff");
        assert_eq!(round_trip(&true), "01");
        assert_eq!(round_trip(&Some(7_u8)), "0107");
        assert_eq!(round_trip(&None::<u8>), "00");
        assert_eq!(round_trip(&"XYZ".to_owned()), "0300000058595a");
        assert_eq!(round_trip(&vec![1_u16, 2]), "0200000001000200");
        assert_eq!(
            round_trip(&SortedVec::new(vec![(1_u8, 2_u8), (1, 3)]).unwrap()),
            "0200000001020103"
        );
        // 1.25: scale 2, mantissa 125.
        assert_eq!(
            round_trip(&Decimal::new(125, 2)),
            "027d000000000000000000000000000000"
        );
        assert_eq!(
            round_trip(&Decimal::new(-125, 2)),
            "0283ffffffffffffffffffffffffffffff"
        );
        assert_eq!(
            round_trip(&ExecId {
                seq: Seq(3),
                index: 1
            }),
            "030000000000000001000000"
        );
    }

    #[test]
    fn decimal_keeps_its_scale_and_drops_the_sign_of_zero() {
        let one = to_bytes(&Decimal::new(10, 1)).unwrap();
        let one_00 = to_bytes(&Decimal::new(100, 2)).unwrap();
        assert_ne!(one, one_00);
        let neg_zero = Decimal::from_i128_with_scale(0, 2).set_sign_negative_and(true);
        let bytes = to_bytes(&neg_zero).unwrap();
        assert_eq!(bytes, to_bytes(&Decimal::new(0, 2)).unwrap());
        let back: Decimal = from_bytes(&bytes).unwrap();
        assert!(!back.is_sign_negative());
        assert_eq!(back.scale(), 2);
        assert_eq!(to_bytes(&back).unwrap(), bytes);
        // Extremes round trip.
        for d in [Decimal::MAX, Decimal::MIN, Decimal::new(1, 28)] {
            round_trip(&d);
        }
    }

    trait SetSign {
        fn set_sign_negative_and(self, negative: bool) -> Self;
    }
    impl SetSign for Decimal {
        fn set_sign_negative_and(mut self, negative: bool) -> Self {
            self.set_sign_negative(negative);
            self
        }
    }

    #[test]
    fn decimal_rejects_out_of_range_parts() {
        let enc = |scale: u8, m: i128| {
            let mut out = vec![scale];
            out.extend_from_slice(&m.to_le_bytes());
            out
        };
        let invalid =
            |b: Vec<u8>| matches!(from_bytes::<Decimal>(&b), Err(XencError::Invalid { .. }));
        assert!(invalid(enc(29, 1)));
        assert!(invalid(enc(0, 1 << 96)));
        assert!(invalid(enc(0, -(1 << 96))));
        assert!(invalid(enc(0, i128::MIN)));
        assert!(invalid(enc(0, i128::MAX)));
        assert!(from_bytes::<Decimal>(&enc(28, (1 << 96) - 1)).is_ok());
    }

    #[test]
    fn strict_decoding() {
        assert_eq!(
            from_bytes::<bool>(&[2]),
            Err(XencError::InvalidFlag {
                what: "bool",
                value: 2
            })
        );
        assert_eq!(
            from_bytes::<Option<u8>>(&[2, 0]),
            Err(XencError::InvalidFlag {
                what: "option",
                value: 2
            })
        );
        assert_eq!(
            from_bytes::<u8>(&[1, 2]),
            Err(XencError::TrailingBytes { count: 1 })
        );
        assert_eq!(
            from_bytes::<u32>(&[1, 2]),
            Err(XencError::UnexpectedEnd {
                needed: 4,
                remaining: 2
            })
        );
        assert_eq!(
            from_bytes::<String>(&[2, 0, 0, 0, 0xff, 0xfe]),
            Err(XencError::InvalidUtf8)
        );
        assert_eq!(
            from_bytes::<SortedVec<u8>>(&[2, 0, 0, 0, 2, 1]),
            Err(XencError::NotSorted)
        );
        assert_eq!(
            from_bytes::<SortedVec<u8>>(&[2, 0, 0, 0, 1, 1]),
            Err(XencError::NotSorted)
        );
        assert!(matches!(
            from_bytes::<AssetCode>(&[3, 0, 0, 0, b'x', b'y', b'z']),
            Err(XencError::Invalid { .. })
        ));
        assert!(SortedVec::from_unsorted(vec![2, 1, 2]).is_err());
    }

    #[test]
    fn hostile_lengths_are_rejected_before_allocating() {
        // u32::MAX elements of u64 in a 4-byte input.
        assert_eq!(
            from_bytes::<Vec<u64>>(&u32::MAX.to_le_bytes()),
            Err(XencError::LengthOverBudget { len: u32::MAX })
        );
        // A million empty strings encode to 4 MB but would take 24 MB as
        // Strings: still within 16x. Their count is bounded by the input.
        let mut many = Vec::new();
        many.extend_from_slice(&1_000_000_u32.to_le_bytes());
        many.resize(4 + 4 * 1_000_000, 0);
        assert_eq!(from_bytes::<Vec<String>>(&many).unwrap().len(), 1_000_000);
        // One more element than the input can hold.
        let mut short = Vec::new();
        short.extend_from_slice(&1_000_001_u32.to_le_bytes());
        short.resize(4 + 4 * 1_000_000, 0);
        assert!(matches!(
            from_bytes::<Vec<String>>(&short),
            Err(XencError::LengthOverBudget { .. })
        ));
        // Elements that are large in memory and small on the wire: 10_000
        // `None`s of a 64-byte array take 10 KB encoded and 650 KB in
        // memory, past the 16x budget.
        let mut amplifying = Vec::new();
        amplifying.extend_from_slice(&10_000_u32.to_le_bytes());
        amplifying.resize(4 + 10_000, 0);
        assert!(matches!(
            from_bytes::<Vec<Option<[u8; 64]>>>(&amplifying),
            Err(XencError::LengthOverBudget { .. })
        ));
    }

    #[derive(Debug, PartialEq)]
    struct Nest(Option<Box<Nest>>);
    impl Decode for Nest {
        const MIN_SIZE: usize = 1;
        fn decode(d: &mut Decoder<'_>) -> Result<Self> {
            Ok(Self(Option::<Self>::decode(d)?.map(Box::new)))
        }
    }

    #[test]
    fn nesting_is_bounded() {
        let nested = |levels: usize| {
            let mut bytes = vec![1u8; levels];
            bytes.push(0);
            from_bytes::<Nest>(&bytes)
        };
        assert!(nested(32).is_ok());
        assert_eq!(nested(33), Err(XencError::TooDeep));
        assert_eq!(nested(100_000), Err(XencError::TooDeep));
    }
}
