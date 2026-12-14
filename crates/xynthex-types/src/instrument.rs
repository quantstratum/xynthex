//! Instrument specs (ECON 3.1) and their validation (ECON 2.2 rule 1).
//!
//! An [`InstrumentSpec`] is the immutable spec recorded in the manifest.
//! [`InstrumentSpec::validate`] checks it against the rules below and, on
//! success, returns a [`ValidatedSpec`] that carries `k_cash`, so the cash
//! of every fill is an exact integer:
//!
//! - `tick`, `lot` and the contract size `M` are positive, and `M = 1` for
//!   spot;
//! - `tick * lot * M / c_q` is a positive integer `k_cash` (rule 1);
//! - `1 <= min_qty <= max_qty`, in lots;
//! - the underlying differs from the quote currency, and settlement is in
//!   the quote currency (linear contracts, ADR 0003);
//! - futures and options are dated and nothing else is: the expiry, the
//!   listing time and the settlement window are whole milliseconds
//!   (CORE 3.1), the listing is before the expiry, and the window is
//!   positive and fits between listing and expiry;
//! - an option's strike is a positive integer;
//! - the symbol equals the canonical symbol built from the kind, the
//!   assets, the expiry date (UTC) and the strike (ECON 3.1).

use crate::error::{Result, TypesError};
use crate::ids::{FeeScheduleId, InstrumentId};
use crate::time::{SimDuration, SimTime};
use crate::units::{CashQ, Lots, Ticks};
use crate::wide::{Exact, Factor, MAX_SCALE, Rounding};
use core::fmt;
use rust_decimal::Decimal;

/// Longest asset code.
pub const MAX_ASSET_CODE_LEN: usize = 12;

/// An asset code such as `XYZ` or `USDC`: 1 to 12 characters in `A-Z0-9`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetCode {
    bytes: [u8; MAX_ASSET_CODE_LEN],
    len: u8,
}

impl AssetCode {
    /// The code `code`.
    ///
    /// # Errors
    ///
    /// [`TypesError::InvalidSpec`] if it is empty, longer than 12 characters
    /// or has characters outside `A-Z0-9`.
    pub fn new(code: &str) -> Result<Self> {
        let raw = code.as_bytes();
        if raw.is_empty()
            || raw.len() > MAX_ASSET_CODE_LEN
            || !raw
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return Err(TypesError::InvalidSpec {
                field: "asset code",
                reason: "must be 1 to 12 characters in A-Z0-9",
            });
        }
        let mut bytes = [0u8; MAX_ASSET_CODE_LEN];
        bytes[..raw.len()].copy_from_slice(raw);
        Ok(Self {
            bytes,
            // raw.len() <= 12.
            len: u8::try_from(raw.len()).unwrap_or(0),
        })
    }

    /// The code as a string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        // Only ASCII bytes are stored.
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

impl fmt::Display for AssetCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for AssetCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AssetCode({})", self.as_str())
    }
}

/// Call or put.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OptionRight {
    /// A call (`C` in the symbol).
    Call,
    /// A put (`P` in the symbol).
    Put,
}

/// The kind of an instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InstrumentKind {
    /// Spot, `M = 1`.
    Spot,
    /// A dated, cash-settled linear future.
    Future,
    /// A linear perpetual swap.
    Perpetual,
    /// A European, cash-settled option on the index.
    Option {
        /// Integer strike in the quote currency.
        strike: u64,
        /// Call or put.
        right: OptionRight,
    },
}

impl InstrumentKind {
    /// True for futures and options.
    #[must_use]
    pub const fn is_dated(self) -> bool {
        matches!(self, Self::Future | Self::Option { .. })
    }
}

/// The terms of a dated instrument.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DatedTerms {
    /// Expiry `T`.
    pub expiry: SimTime,
    /// Listing time.
    pub listing_time: SimTime,
    /// Settlement window `W`: fixings over `(T - W, T]` (ECON 7).
    pub settlement_window: SimDuration,
    /// The nominal instant of the expiry's calendar date (ECON 3.7,
    /// "Option-Chain-OrderBook expiration key"): its `YYYYMMDD` is the
    /// symbol date and it keys the leaf hierarchy. `None` means `expiry`
    /// itself, as on the real calendar. Never used for economics.
    pub date_key: Option<SimTime>,
}

// `date_key` is printed only when set, so the debug text of a real-calendar
// spec, which test fingerprints hash, is the X-M2 text.
impl fmt::Debug for DatedTerms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("DatedTerms");
        d.field("expiry", &self.expiry)
            .field("listing_time", &self.listing_time)
            .field("settlement_window", &self.settlement_window);
        if let Some(key) = self.date_key {
            d.field("date_key", &key);
        }
        d.finish()
    }
}

impl DatedTerms {
    /// The instant whose UTC date is the symbol date: `date_key`, or
    /// `expiry` when it is `None`.
    #[must_use]
    pub fn key(&self) -> SimTime {
        self.date_key.unwrap_or(self.expiry)
    }
}

/// The cash quantum `c_q`: a power of ten `10^-dp` of the quote currency,
/// with `dp` at most 28 (default `1e-6`, ECON 2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CashQuantum {
    dp: u32,
}

impl CashQuantum {
    /// `1e-6`, the ECON default.
    pub const MICRO: Self = Self { dp: 6 };

    /// The quantum `value`.
    ///
    /// # Errors
    ///
    /// [`TypesError::InvalidSpec`] unless it is `10^-dp` with `0 <= dp <= 28`.
    pub fn new(value: Decimal) -> Result<Self> {
        let v = value.normalize();
        if v <= Decimal::ZERO || v.mantissa() != 1 || v.scale() > MAX_SCALE {
            return Err(TypesError::InvalidSpec {
                field: "cash quantum",
                reason: "must be a positive power of ten 10^-dp with dp <= 28",
            });
        }
        Ok(Self { dp: v.scale() })
    }

    /// Decimal places of the quantum (6 for `1e-6`).
    #[must_use]
    pub const fn dp(self) -> u32 {
        self.dp
    }

    /// The quantum as a `Decimal`.
    #[must_use]
    pub fn value(self) -> Decimal {
        Decimal::new(1, self.dp)
    }
}

/// An instrument spec as recorded in the manifest (ECON 3.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InstrumentSpec {
    /// Dense id in listing order.
    pub id: InstrumentId,
    /// Canonical symbol.
    pub symbol: String,
    /// Kind.
    pub kind: InstrumentKind,
    /// Underlying asset (`XYZ`).
    pub underlying: AssetCode,
    /// Quote currency (`USDC`).
    pub quote: AssetCode,
    /// Settlement currency (`USDC`; equal to the quote, ADR 0003).
    pub settlement: AssetCode,
    /// Contract size `M`: units of underlying per contract.
    pub contract_size: Decimal,
    /// Price grid, in quote currency per unit of underlying.
    pub tick: Decimal,
    /// Quantity grid, in contracts (in XYZ for spot).
    pub lot: Decimal,
    /// Smallest order, in lots.
    pub min_qty: Lots,
    /// Largest order, in lots.
    pub max_qty: Lots,
    /// Fee schedule (ECON 10.4).
    pub fee_schedule: FeeScheduleId,
    /// Expiry, listing and settlement window; present exactly for futures
    /// and options.
    pub dated: Option<DatedTerms>,
}

impl InstrumentSpec {
    /// The canonical symbol of this spec (ECON 3.1):
    /// `XYZ-USDC`, `XYZ-YYYYMMDD`, `XYZ-PERP` or `XYZ-YYYYMMDD-STRIKE-C|P`.
    ///
    /// # Errors
    ///
    /// [`TypesError::InvalidSpec`] if a dated kind has no expiry.
    pub fn canonical_symbol(&self) -> Result<String> {
        let u = self.underlying;
        let date = || {
            self.dated
                .map(|d| d.key().yyyymmdd())
                .ok_or(TypesError::InvalidSpec {
                    field: "expiry",
                    reason: "futures and options must be dated",
                })
        };
        Ok(match self.kind {
            InstrumentKind::Spot => format!("{u}-{}", self.quote),
            InstrumentKind::Future => format!("{u}-{}", date()?),
            InstrumentKind::Perpetual => format!("{u}-PERP"),
            InstrumentKind::Option { strike, right } => {
                let r = match right {
                    OptionRight::Call => 'C',
                    OptionRight::Put => 'P',
                };
                format!("{u}-{}-{strike}-{r}", date()?)
            }
        })
    }

    /// Validates the spec against `c_q` (see the module rules).
    ///
    /// # Errors
    ///
    /// [`TypesError::InvalidSpec`] naming the field that breaks a rule, and
    /// [`TypesError::Overflow`] if `k_cash` does not fit.
    pub fn validate(self, c_q: CashQuantum) -> Result<ValidatedSpec> {
        let invalid = |field, reason| Err(TypesError::InvalidSpec { field, reason });
        for (field, v) in [
            ("contract size", self.contract_size),
            ("tick", self.tick),
            ("lot", self.lot),
        ] {
            if v <= Decimal::ZERO {
                return invalid(field, "must be positive");
            }
        }
        if self.kind == InstrumentKind::Spot && self.contract_size != Decimal::ONE {
            return invalid("contract size", "must be 1 for spot");
        }
        if self.min_qty.get() < 1 {
            return invalid("min_qty", "must be at least one lot");
        }
        if self.max_qty < self.min_qty {
            return invalid("max_qty", "must be at least min_qty");
        }
        if self.underlying == self.quote {
            return invalid("quote", "must differ from the underlying");
        }
        if self.settlement != self.quote {
            return invalid(
                "settlement",
                "must be the quote currency (linear, ADR 0003)",
            );
        }
        match (self.kind.is_dated(), self.dated) {
            (true, None) => return invalid("expiry", "futures and options must be dated"),
            (false, Some(_)) => {
                return invalid("expiry", "only futures and options are dated");
            }
            (true, Some(d)) => validate_dated(d)?,
            (false, None) => {}
        }
        if let InstrumentKind::Option { strike: 0, .. } = self.kind {
            return invalid("strike", "must be positive");
        }
        if self.symbol != self.canonical_symbol()? {
            return invalid("symbol", "must equal the canonical symbol of the spec");
        }
        let k_cash = k_cash(self.tick, self.lot, self.contract_size, c_q)?;
        Ok(ValidatedSpec {
            spec: self,
            c_q,
            k_cash,
        })
    }
}

fn validate_dated(d: DatedTerms) -> Result<()> {
    let invalid = |field, reason| Err(TypesError::InvalidSpec { field, reason });
    d.expiry.ensure_whole_ms("expiry")?;
    d.listing_time.ensure_whole_ms("listing time")?;
    if !d.settlement_window.is_whole_ms() {
        return invalid("settlement window", "must be a whole millisecond");
    }
    let Some(life) = d.expiry.since(d.listing_time).filter(|l| l.0 > 0) else {
        return invalid("listing time", "must be before the expiry");
    };
    if let Some(key) = d.date_key {
        key.ensure_whole_ms("date key")?;
    }
    if d.settlement_window.0 == 0 {
        return invalid("settlement window", "must be positive");
    }
    if d.settlement_window > life {
        return invalid("settlement window", "must fit between listing and expiry");
    }
    Ok(())
}

/// `tick * lot * M / c_q` when it is a positive integer.
fn k_cash(tick: Decimal, lot: Decimal, m: Decimal, c_q: CashQuantum) -> Result<u128> {
    let op = "k_cash";
    let exact = Exact::product(&[Factor::Dec(tick), Factor::Dec(lot), Factor::Dec(m)], op)?;
    // In quanta: truncated and rounded up agree only on an integer.
    let down = exact.round_to_units(c_q.dp(), Rounding::TowardZero, op)?;
    let up = exact.round_to_units(c_q.dp(), Rounding::Up, op)?;
    if down != up || down <= 0 {
        return Err(TypesError::InvalidSpec {
            field: "k_cash",
            reason: "tick * lot * contract size / c_q must be a positive integer",
        });
    }
    u128::try_from(down).map_err(|_| TypesError::Overflow { op })
}

/// A spec that passed [`InstrumentSpec::validate`], with its `k_cash`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ValidatedSpec {
    spec: InstrumentSpec,
    c_q: CashQuantum,
    k_cash: u128,
}

impl ValidatedSpec {
    /// The spec.
    #[must_use]
    pub fn spec(&self) -> &InstrumentSpec {
        &self.spec
    }

    /// The cash quantum it was validated against.
    #[must_use]
    pub fn cash_quantum(&self) -> CashQuantum {
        self.c_q
    }

    /// `tick * lot * M / c_q`: cash quanta per tick and lot.
    #[must_use]
    pub fn k_cash(&self) -> u128 {
        self.k_cash
    }

    /// The cash of a fill of `n` lots at `p` ticks: `p * n * k_cash` quanta,
    /// exactly (ECON 2.2 rule 1).
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] if it does not fit in an `i128`.
    pub fn cash(&self, p: Ticks, n: Lots) -> Result<CashQ> {
        let op = "cash";
        Exact::product(
            &[
                Factor::UInt(p.get()),
                Factor::UInt(u128::from(n.get())),
                Factor::UInt(self.k_cash),
            ],
            op,
        )?
        .round_to_units(0, Rounding::TowardZero, op)
        .map(CashQ)
    }
}
