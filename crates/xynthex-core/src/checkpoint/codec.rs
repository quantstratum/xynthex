//! The checkpoint codec: `xenc/1` (CORE 10.1) for the state types of the
//! core, which keep `BTreeMap`s, `BTreeSet`s and `VecDeque`s in memory.
//!
//! [`Ck`] is a local trait so that it can be implemented for the standard
//! collections: a map is a sequence of `(key, value)` pairs and a set a
//! sequence of keys, both strictly increasing, which the decoder checks, so
//! every value has one encoding. Scalars, ids, decimals and strings encode
//! as `xenc` does. Decoding is strict: every sequence is charged to the
//! `xenc` decode budget before anything is allocated (`get_len`), and
//! every read that ends early is an error.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use xynthex_types::xenc::{Decode, Decoder, Encode, XencError, put_tag};
use xynthex_types::{
    AccountId, AgentId, AssetCode, ClOrdId, Decimal, FeeScheduleId, InstrumentId, Lots, OrderId,
    Seq, SessionId, SimDuration, SimTime, Ticks, TradeId,
};

pub(crate) type R<T> = Result<T, XencError>;

/// A value of the checkpoint (`docs/design/checkpoint.md`): its canonical encoding and its strict decoding.
pub(crate) trait Ck: Sized {
    /// Appends the encoding of `self`.
    fn put(&self, out: &mut Vec<u8>) -> R<()>;
    /// Decodes one value.
    fn get(d: &mut Decoder<'_>) -> R<Self>;
}

/// An invalid value.
pub(crate) const fn invalid(what: &'static str) -> XencError {
    XencError::Invalid { what }
}

macro_rules! via_xenc {
    ($($t:ty),* $(,)?) => {$(
        impl Ck for $t {
            fn put(&self, out: &mut Vec<u8>) -> R<()> {
                Encode::encode(self, out)
            }
            fn get(d: &mut Decoder<'_>) -> R<Self> {
                <$t as Decode>::decode(d)
            }
        }
    )*};
}
via_xenc!(
    u8,
    u16,
    u32,
    u64,
    u128,
    i64,
    i128,
    bool,
    String,
    Decimal,
    AccountId,
    AgentId,
    ClOrdId,
    FeeScheduleId,
    InstrumentId,
    OrderId,
    Seq,
    SessionId,
    SimDuration,
    SimTime,
    Ticks,
    Lots,
    TradeId,
    AssetCode,
);

impl Ck for i32 {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        Encode::encode(&i64::from(*self), out)
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        i32::try_from(i64::decode(d)?).map_err(|_| invalid("i32"))
    }
}

impl Ck for usize {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        u64::try_from(*self)
            .map_err(|_| invalid("usize"))?
            .encode(out)
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        usize::try_from(u64::decode(d)?).map_err(|_| invalid("usize"))
    }
}

/// Writes a sequence length.
pub(crate) fn put_len(out: &mut Vec<u8>, n: usize) -> R<()> {
    u32::try_from(n)
        .map_err(|_| XencError::TooLong)?
        .encode(out)
}

/// Reads the length of a sequence of `T` and charges its allocation to the
/// decoder's budget (`xenc`: 16 times the input plus 4 KiB), so a hostile
/// length cannot make the decoder reserve more than a constant times the
/// input, however large `T` is in memory. Every element takes at least
/// one byte.
pub(crate) fn get_len<T>(d: &mut Decoder<'_>) -> R<usize> {
    d.seq_len(1, std::mem::size_of::<T>())
}

impl<T: Ck> Ck for Option<T> {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        match self {
            None => false.encode(out),
            Some(v) => {
                true.encode(out)?;
                v.put(out)
            }
        }
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        if bool::decode(d)? {
            T::get(d).map(Some)
        } else {
            Ok(None)
        }
    }
}

impl<T: Ck> Ck for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        put_len(out, self.len())?;
        self.iter().try_for_each(|v| v.put(out))
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        let n = get_len::<T>(d)?;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(T::get(d)?);
        }
        Ok(v)
    }
}

impl<T: Ck> Ck for VecDeque<T> {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        put_len(out, self.len())?;
        self.iter().try_for_each(|v| v.put(out))
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        Vec::<T>::get(d).map(VecDeque::from)
    }
}

impl<T: Ck, const N: usize> Ck for [T; N]
where
    [T; N]: Default,
{
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        self.iter().try_for_each(|v| v.put(out))
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        let mut a = <[T; N]>::default();
        for slot in &mut a {
            *slot = T::get(d)?;
        }
        Ok(a)
    }
}

impl<K: Ck + Ord, V: Ck> Ck for BTreeMap<K, V> {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        put_len(out, self.len())?;
        for (k, v) in self {
            k.put(out)?;
            v.put(out)?;
        }
        Ok(())
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        let n = get_len::<(K, V)>(d)?;
        let mut m = BTreeMap::new();
        for _ in 0..n {
            let k = K::get(d)?;
            let v = V::get(d)?;
            if m.last_key_value().is_some_and(|(last, _)| *last >= k) {
                return Err(XencError::NotSorted);
            }
            m.insert(k, v);
        }
        Ok(m)
    }
}

impl<K: Ck + Ord> Ck for BTreeSet<K> {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        put_len(out, self.len())?;
        self.iter().try_for_each(|k| k.put(out))
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        let n = get_len::<K>(d)?;
        let mut s = BTreeSet::new();
        for _ in 0..n {
            let k = K::get(d)?;
            if s.last().is_some_and(|last| *last >= k) {
                return Err(XencError::NotSorted);
            }
            s.insert(k);
        }
        Ok(s)
    }
}

macro_rules! ck_tuple {
    ($($t:ident),+) => {
        impl<$($t: Ck),+> Ck for ($($t,)+) {
            #[allow(non_snake_case)]
            fn put(&self, out: &mut Vec<u8>) -> R<()> {
                let ($($t,)+) = self;
                $($t.put(out)?;)+
                Ok(())
            }
            fn get(d: &mut Decoder<'_>) -> R<Self> {
                Ok(($($t::get(d)?,)+))
            }
        }
    };
}
ck_tuple!(A, B);
ck_tuple!(A, B, C);
ck_tuple!(A, B, C, D);
ck_tuple!(A, B, C, D, E);

/// A struct whose every field is [`Ck`], encoded field by field in the
/// order given (which is the format: append fields only with a schema
/// bump).
macro_rules! ck_struct {
    ($t:ty { $($f:ident),+ $(,)? }) => {
        impl $crate::checkpoint::codec::Ck for $t {
            fn put(&self, out: &mut Vec<u8>) -> $crate::checkpoint::codec::R<()> {
                $($crate::checkpoint::codec::Ck::put(&self.$f, out)?;)+
                Ok(())
            }
            fn get(
                d: &mut xynthex_types::xenc::Decoder<'_>,
            ) -> $crate::checkpoint::codec::R<Self> {
                Ok(Self {
                    $($f: $crate::checkpoint::codec::Ck::get(d)?,)+
                })
            }
        }
    };
}
pub(crate) use ck_struct;

/// A field-less enum, as a `u16` tag in the order given (append only).
macro_rules! ck_unit_enum {
    ($t:ty { $($v:ident),+ $(,)? }) => {
        impl $crate::checkpoint::codec::Ck for $t {
            fn put(&self, out: &mut Vec<u8>) -> $crate::checkpoint::codec::R<()> {
                let all = [$(<$t>::$v),+];
                let tag = all
                    .iter()
                    .position(|v| v == self)
                    .and_then(|i| u16::try_from(i).ok())
                    .ok_or($crate::checkpoint::codec::invalid(stringify!($t)))?;
                xynthex_types::xenc::put_tag(out, tag);
                Ok(())
            }
            fn get(
                d: &mut xynthex_types::xenc::Decoder<'_>,
            ) -> $crate::checkpoint::codec::R<Self> {
                let all = [$(<$t>::$v),+];
                let tag = d.tag()?;
                all.get(usize::from(tag))
                    .copied()
                    .ok_or(xynthex_types::xenc::XencError::UnknownTag {
                        what: stringify!($t),
                        tag,
                    })
            }
        }
    };
}
pub(crate) use ck_unit_enum;

/// Writes an enum tag (re-exported for the hand-written enums).
pub(crate) fn tag(out: &mut Vec<u8>, t: u16) {
    put_tag(out, t);
}

/// An unknown tag of `what`.
pub(crate) const fn unknown(what: &'static str, tag: u16) -> XencError {
    XencError::UnknownTag { what, tag }
}

/// The encoding of `value`.
pub(crate) fn bytes_of<T: Ck>(value: &T) -> R<Vec<u8>> {
    let mut out = Vec::new();
    value.put(&mut out)?;
    Ok(out)
}

/// The value of `bytes`, which must be read to the end.
pub(crate) fn value_of<T: Ck>(bytes: &[u8]) -> R<T> {
    let mut d = Decoder::new(bytes);
    let v = T::get(&mut d)?;
    d.finish()?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_and_sets_must_be_strictly_increasing() {
        let m: BTreeMap<u32, u64> = [(1, 10), (2, 20)].into_iter().collect();
        let bytes = bytes_of(&m).unwrap();
        assert_eq!(value_of::<BTreeMap<u32, u64>>(&bytes).unwrap(), m);
        // Swap the two pairs: (2, 20), (1, 10).
        let mut swapped = bytes[..4].to_vec();
        swapped.extend_from_slice(&bytes[16..]);
        swapped.extend_from_slice(&bytes[4..16]);
        assert_eq!(
            value_of::<BTreeMap<u32, u64>>(&swapped),
            Err(XencError::NotSorted)
        );
        let s: BTreeSet<u64> = [3, 4].into_iter().collect();
        let mut b = bytes_of(&s).unwrap();
        b[4..12].copy_from_slice(&4_u64.to_le_bytes());
        assert_eq!(value_of::<BTreeSet<u64>>(&b), Err(XencError::NotSorted));
    }

    #[test]
    fn a_length_beyond_the_input_is_refused_before_allocation() {
        let bytes = u32::MAX.to_le_bytes();
        assert!(matches!(
            value_of::<Vec<u64>>(&bytes),
            Err(XencError::LengthOverBudget { .. })
        ));
    }

    /// A large element type behind a hostile length: the length fits the
    /// bytes left (one byte per element), but the reservation would be
    /// gigabytes. The budget refuses it before any allocation.
    #[test]
    fn a_hostile_length_is_refused_by_the_allocation_budget() {
        type Big = ([u128; 16], Option<String>);
        let n: u32 = 4_000_000;
        let mut bytes = n.to_le_bytes().to_vec();
        bytes.resize(4 + usize::try_from(n).unwrap(), 0);
        // 4e6 elements of 280 B would reserve about 1.1 GB.
        assert!(std::mem::size_of::<Big>() * 4_000_000 > 1_000_000_000);
        assert!(matches!(
            value_of::<Vec<Big>>(&bytes),
            Err(XencError::LengthOverBudget { .. })
        ));
        assert!(matches!(
            value_of::<BTreeMap<u8, Big>>(&bytes),
            Err(XencError::LengthOverBudget { .. })
        ));
        assert!(matches!(
            value_of::<VecDeque<Big>>(&bytes),
            Err(XencError::LengthOverBudget { .. })
        ));
        // Within the budget a real sequence still decodes.
        let v: Vec<u8> = vec![7; 1000];
        assert_eq!(value_of::<Vec<u8>>(&bytes_of(&v).unwrap()).unwrap(), v);
    }

    #[test]
    fn trailing_bytes_are_refused() {
        let mut bytes = bytes_of(&7_u64).unwrap();
        bytes.push(0);
        assert!(matches!(
            value_of::<u64>(&bytes),
            Err(XencError::TrailingBytes { count: 1 })
        ));
    }
}
