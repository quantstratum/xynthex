//! Fee schedules (ECON 10.4).
//!
//! A fee is computed once per side of the original fill, as one exact
//! product, and truncated toward zero to cash quanta (ECON 2.2 rule 2). A
//! negative fee is a rebate. Splitting a flip into a close and an open never
//! recomputes it.

use super::LedgerError;
use xynthex_types::{
    Decimal, Exact, Factor, InstrumentKind, Lots, Ticks, ValidatedSpec, round_fee,
};

/// `1 / 10_000`, basis points to a fraction.
const BPS: Decimal = Decimal::from_parts(1, 0, 0, false, 4);
/// The largest rate magnitude: 100 % of the base.
const MAX_BPS: Decimal = Decimal::from_parts(10_000, 0, 0, false, 0);

/// What a fee is charged on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FeeBasis {
    /// The fill's cash notional `p * n * k_cash` (spot, futures, perp).
    Notional,
    /// `min(bps * I_t * contracts * M, cap * premium)` (options, default).
    UnderlyingCapped {
        /// Largest fee as a fraction of the premium, in `[0, 1]`.
        cap: Decimal,
    },
    /// The premium cash, as `Notional` on the premium (options, declared
    /// alternative).
    Premium,
}

/// A per-instrument fee schedule `(maker_bps, taker_bps, basis)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FeeSchedule {
    /// Maker rate in basis points; negative is a rebate.
    pub maker_bps: Decimal,
    /// Taker rate in basis points.
    pub taker_bps: Decimal,
    /// What the rates apply to.
    pub basis: FeeBasis,
}

impl FeeSchedule {
    /// Checks the schedule against the instrument kind.
    ///
    /// # Errors
    ///
    /// [`LedgerError::InvalidFeeSchedule`] if a rate is outside
    /// `[-10_000, 10_000]` bps, an option rate is negative (no option rebates
    /// in v1), a cap is outside `[0, 1]`, or the basis does not fit the
    /// kind (option bases only for options, `Notional` only for the others).
    pub fn validate(&self, kind: InstrumentKind) -> Result<(), LedgerError> {
        let invalid = |reason| Err(LedgerError::InvalidFeeSchedule { reason });
        for bps in [self.maker_bps, self.taker_bps] {
            if bps.abs() > MAX_BPS {
                return invalid("a rate is outside [-10000, 10000] bps");
            }
        }
        let is_option = matches!(kind, InstrumentKind::Option { .. });
        match (self.basis, is_option) {
            (FeeBasis::Notional, false) => Ok(()),
            (FeeBasis::Notional, true) => invalid("options use an option basis"),
            (FeeBasis::UnderlyingCapped { .. } | FeeBasis::Premium, false) => {
                invalid("only options use an option basis")
            }
            (basis, true) => {
                if self.maker_bps < Decimal::ZERO || self.taker_bps < Decimal::ZERO {
                    return invalid("option fees are not negative (no option rebates)");
                }
                if let FeeBasis::UnderlyingCapped { cap } = basis
                    && (cap < Decimal::ZERO || cap > Decimal::ONE)
                {
                    return invalid("the cap is outside [0, 1]");
                }
                Ok(())
            }
        }
    }

    /// The fee in cash quanta of one side of a fill of `n` lots at `p`
    /// ticks, at the published index `index`.
    ///
    /// # Errors
    ///
    /// Arithmetic errors ([`LedgerError::Types`]).
    pub fn fee(
        &self,
        maker: bool,
        spec: &ValidatedSpec,
        p: Ticks,
        n: Lots,
        index: Decimal,
    ) -> Result<i128, LedgerError> {
        let bps = if maker {
            self.maker_bps
        } else {
            self.taker_bps
        };
        let s = spec.spec();
        let c_q = spec.cash_quantum();
        let (p, n) = (Factor::UInt(p.get()), Factor::UInt(u128::from(n.get())));
        let (tick, lot, m) = (
            Factor::Dec(s.tick),
            Factor::Dec(s.lot),
            Factor::Dec(s.contract_size),
        );
        let fee = match self.basis {
            // p * tick * n * lot * M is the cash notional in the quote
            // currency, the same value as p * n * k_cash quanta.
            FeeBasis::Notional | FeeBasis::Premium => Exact::product(
                &[Factor::Dec(bps), Factor::Dec(BPS), p, tick, n, lot, m],
                "fee",
            )?,
            FeeBasis::UnderlyingCapped { cap } => {
                let on_underlying = Exact::product(
                    &[
                        Factor::Dec(bps),
                        Factor::Dec(BPS),
                        Factor::Dec(index),
                        n,
                        lot,
                        m,
                    ],
                    "fee",
                )?;
                let capped = Exact::product(&[Factor::Dec(cap), p, tick, n, lot, m], "fee")?;
                if capped.compare(&on_underlying)?.is_lt() {
                    capped
                } else {
                    on_underlying
                }
            }
        };
        Ok(round_fee(&fee, c_q)?.get())
    }
}
