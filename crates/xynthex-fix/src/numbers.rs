//! Prices, quantities and `ClOrdId`s on the wire (`docs/design/gateway.md`
//! 12.1 S3, S4).
//!
//! A FIX price is a decimal that must be an exact multiple of the
//! instrument's tick; it is converted to `Ticks` (`u128`) exactly, in
//! integers, never through a float or a 96 bit `Decimal`, so prices whose
//! tick count passes 2^96 convert both ways. A quantity is a whole number
//! of lots. A `ClOrdId` is a decimal `u64` with no sign and no leading zero.

use xynthex_types::{ClOrdId, Decimal, Lots, Ticks};

/// A decimal written as digits, an optional point and digits.
struct Digits<'a> {
    int: &'a str,
    frac: &'a str,
}

fn digits(s: &str) -> Option<Digits<'_>> {
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let ok = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    if int.is_empty() || !ok(int) || !ok(frac) || (s.contains('.') && frac.is_empty()) {
        return None;
    }
    Some(Digits { int, frac })
}

/// `10^n` as `u128`, if it fits.
fn pow10(n: usize) -> Option<u128> {
    10u128.checked_pow(u32::try_from(n).ok()?)
}

/// The tick as `(mantissa, scale)`, positive.
fn tick_parts(tick: Decimal) -> Option<(u128, usize)> {
    let t = tick.normalize();
    let m = u128::try_from(t.mantissa()).ok().filter(|m| *m > 0)?;
    Some((m, usize::try_from(t.scale()).ok()?))
}

/// A FIX price (`44`) to ticks: an exact, positive multiple of `tick`.
/// `None` for a malformed price, a price that is not a multiple of the
/// tick, zero, or one past `u128` ticks (`InvalidPrice`).
#[must_use]
pub fn price_to_ticks(price: &str, tick: Decimal) -> Option<Ticks> {
    let d = digits(price)?;
    let (m, ts) = tick_parts(tick)?;
    // Trailing zeros of the fraction carry no value.
    let frac = d.frac.trim_end_matches('0');
    // price = N / 10^s with N the digits; ticks = N * 10^ts / (m * 10^s).
    let joined = format!("{}{}", d.int, frac);
    let joined = joined.trim_start_matches('0');
    if joined.is_empty() {
        return None;
    }
    if joined.len() > 39 {
        return None;
    }
    let n: u128 = joined.parse().ok()?;
    let s = frac.len();
    // Bring both sides to one scale without dividing.
    let (num, den) = if ts >= s {
        (n.checked_mul(pow10(ts - s)?)?, m)
    } else {
        (n, m.checked_mul(pow10(s - ts)?)?)
    };
    (num % den == 0).then_some(Ticks(num / den))
}

/// Ticks to the FIX price text: `ticks * tick`, exact, at the tick's
/// scale. Works past `u128` products (`fix_d_price_above_2_96`).
#[must_use]
pub fn ticks_to_price(ticks: Ticks, tick: Decimal) -> String {
    let Some((m, ts)) = tick_parts(tick) else {
        return "0".into();
    };
    let digits = mul_decimal(ticks.0, m);
    if ts == 0 {
        return digits;
    }
    let padded = format!("{digits:0>width$}", width = ts + 1);
    let (int, frac) = padded.split_at(padded.len() - ts);
    format!("{int}.{frac}")
}

/// `a * b` in decimal digits, for any `u128` operands.
fn mul_decimal(a: u128, b: u128) -> String {
    if let Some(p) = a.checked_mul(b) {
        return p.to_string();
    }
    // Schoolbook multiplication on base 10^9 limbs.
    let limbs = |mut x: u128| {
        let mut v = Vec::new();
        while x > 0 {
            v.push(x % 1_000_000_000);
            x /= 1_000_000_000;
        }
        v
    };
    let (x, y) = (limbs(a), limbs(b));
    let mut out = vec![0u128; x.len() + y.len() + 1];
    for (i, xi) in x.iter().enumerate() {
        let mut carry = 0u128;
        for (j, yj) in y.iter().enumerate() {
            let cur = out[i + j] + xi * yj + carry;
            out[i + j] = cur % 1_000_000_000;
            carry = cur / 1_000_000_000;
        }
        let mut k = i + y.len();
        while carry > 0 {
            let cur = out[k] + carry;
            out[k] = cur % 1_000_000_000;
            carry = cur / 1_000_000_000;
            k += 1;
        }
    }
    while out.len() > 1 && out.last() == Some(&0) {
        out.pop();
    }
    let mut s = out.last().map(u128::to_string).unwrap_or_default();
    for limb in out.iter().rev().skip(1) {
        s.push_str(&format!("{limb:09}"));
    }
    s
}

/// A FIX quantity (`38`) to lots: a positive whole number (`InvalidQuantity`
/// otherwise; a zero is the core's to refuse only on a replace, so it is
/// refused here for a new order by the caller).
#[must_use]
pub fn qty_to_lots(qty: &str) -> Option<Lots> {
    let d = digits(qty)?;
    if !d.frac.bytes().all(|b| b == b'0') || d.int.len() > 20 {
        return None;
    }
    d.int.parse::<u64>().ok().map(Lots)
}

/// A FIX `ClOrdID (11)` to the core's `ClOrdId`: `1..=u64::MAX` in decimal,
/// no sign, no leading zero, at most 20 digits (S3).
#[must_use]
pub fn cl_ord_id(text: &str) -> Option<ClOrdId> {
    if text.is_empty()
        || text.len() > 20
        || !text.bytes().all(|b| b.is_ascii_digit())
        || text.starts_with('0')
    {
        return None;
    }
    text.parse::<u64>().ok().map(ClOrdId)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    #[test]
    fn prices_are_exact_tick_multiples() {
        assert_eq!(price_to_ticks("100.25", d("0.05")), Some(Ticks(2005)));
        assert_eq!(price_to_ticks("100.2500", d("0.05")), Some(Ticks(2005)));
        assert_eq!(price_to_ticks("100", d("0.5")), Some(Ticks(200)));
        assert_eq!(price_to_ticks("100.26", d("0.05")), None);
        for bad in ["", "-1", "1e3", "1.", ".5", "0", "0.00", "1,5", " 1"] {
            assert_eq!(price_to_ticks(bad, d("0.01")), None, "{bad}");
        }
        assert_eq!(ticks_to_price(Ticks(2005), d("0.05")), "100.25");
        assert_eq!(ticks_to_price(Ticks(7), d("0.01")), "0.07");
        assert_eq!(ticks_to_price(Ticks(200), d("0.5")), "100.0");
    }

    /// fix_d_price_above_2_96: a price whose tick count passes 2^96 (beyond
    /// a `Decimal`) converts both ways exactly.
    #[test]
    fn fix_d_price_above_2_96() {
        let big = Ticks(1u128 << 100);
        let tick = d("0.0001");
        let text = ticks_to_price(big, tick);
        assert_eq!(text, "126765060022822940149670320.5376");
        assert_eq!(price_to_ticks(&text, tick), Some(big));
        // And past a u128 product in the rendering.
        let huge = Ticks(u128::MAX);
        let text = ticks_to_price(huge, d("12.5"));
        assert_eq!(text, "4253529586511730793292182592897102643187.5");
        // Past u128 ticks: refused.
        assert_eq!(price_to_ticks(&format!("{}0", u128::MAX), d("1")), None);
    }

    #[test]
    fn quantities_and_cl_ord_ids() {
        assert_eq!(qty_to_lots("100"), Some(Lots(100)));
        assert_eq!(qty_to_lots("100.00"), Some(Lots(100)));
        assert_eq!(qty_to_lots("100.5"), None);
        assert_eq!(qty_to_lots("-1"), None);
        assert_eq!(cl_ord_id("1"), Some(ClOrdId(1)));
        assert_eq!(cl_ord_id("18446744073709551615"), Some(ClOrdId(u64::MAX)));
        for bad in ["", "0", "01", "18446744073709551616", "+1", "abc", "1.0"] {
            assert_eq!(cl_ord_id(bad), None, "{bad}");
        }
    }
}
