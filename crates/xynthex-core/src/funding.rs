//! Perpetual funding (XM2-12, ECON 15): premium samples, the rate with its
//! clamps, and the snapshot payment between the CCP and every perp position,
//! rounded half to even per account (the ledger rounds the flows, and the
//! CCP absorbs the residual).

use crate::ledger::{Cause, CcpFlow, Ledger, LedgerInput, Refs};
use crate::orders::Side;
use crate::router::Router;
use rust_decimal::RoundingStrategy;
use std::collections::BTreeMap;
use xynthex_types::{
    Decimal, Exact, Factor, InstrumentId, InstrumentKind, Lots, Seq, SimDuration, SimTime,
};

/// Nanoseconds in a 365-day year.
const NS_PER_YEAR: u64 = 31_536_000_000_000_000;

/// Decimals of a published rate (ECON 2.1).
const RATE_DECIMALS: u32 = 10;

/// Why a funding step failed. It halts the run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FundingError {
    /// A parameter is out of its domain.
    #[error("invalid funding parameter: {0}")]
    InvalidParam(&'static str),
    /// Checked arithmetic overflowed.
    #[error("funding arithmetic failed in {0}")]
    Arithmetic(&'static str),
    /// The instrument is not a listed perpetual, or its book refused a query.
    #[error("no perpetual book {0}")]
    Book(InstrumentId),
}

type Result<T> = std::result::Result<T, FundingError>;

/// The funding parameters (ECON 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FundingParams {
    /// Interval `H`. Default 8 h.
    pub interval: SimDuration,
    /// Premium sampling interval. Default 60 s; divides `H`.
    pub premium_interval: SimDuration,
    /// Impact quantity of the premium samples.
    pub impact_qty: Lots,
    /// `r`.
    pub r: Decimal,
    /// `q`.
    pub q: Decimal,
    /// `c_1`, the clamp of `i - Pbar`. Default 0.0005.
    pub c1: Decimal,
    /// The cap per interval. Default 0.0075.
    pub cap: Decimal,
}

/// One funding event, recorded in the tape (ECON 15.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FundingRecord {
    /// The perpetual.
    pub instrument: InstrumentId,
    /// `t_f`.
    pub t: SimTime,
    /// `Pbar`, 0 with no valid sample.
    pub premium: Decimal,
    /// Valid samples in the interval.
    pub valid_samples: u64,
    /// The interest component `i`.
    pub interest: Decimal,
    /// The published rate.
    pub rate: Decimal,
    /// `mark_P(t_f)`.
    pub mark: Decimal,
    /// The ledger input with the per-account flows.
    pub input: LedgerInput,
}

fn checked(value: Option<Decimal>, op: &'static str) -> Result<Decimal> {
    value.ok_or(FundingError::Arithmetic(op))
}

/// One premium sample (ECON 15.1) from the impact bid price `ibp`, the
/// impact ask price `iap` and the published index:
/// `[max(0, IBP - I) - max(0, I - IAP)] / I`.
///
/// # Errors
///
/// [`FundingError`]: an index at or below 0, or an overflow.
pub fn premium_sample(ibp: Decimal, iap: Decimal, index: Decimal) -> Result<Decimal> {
    if index <= Decimal::ZERO {
        return Err(FundingError::InvalidParam("index"));
    }
    let above = checked(ibp.checked_sub(index), "premium")?.max(Decimal::ZERO);
    let below = checked(index.checked_sub(iap), "premium")?.max(Decimal::ZERO);
    checked(
        above.checked_sub(below).and_then(|v| v.checked_div(index)),
        "premium",
    )
}

/// The rate of an interval whose premium index is `premium` (ECON 15.2):
/// the interest component `i = (r - q) * H / 365 d` and the published rate
/// `clamp(Pbar + clamp(i - Pbar, -c_1, c_1), -cap, cap)`, rounded half to
/// even to 10 decimals. A funding event and the edge's predicted rate
/// (`docs/design/gateway.md` 13.8.2) both use it.
///
/// # Errors
///
/// [`FundingError::Arithmetic`].
pub fn rate_of(params: &FundingParams, premium: Decimal) -> Result<(Decimal, Decimal)> {
    let p = params;
    let years = checked(
        Decimal::from(p.interval.0).checked_div(Decimal::from(NS_PER_YEAR)),
        "interest",
    )?;
    let interest = checked(
        p.r.checked_sub(p.q).and_then(|c| c.checked_mul(years)),
        "interest",
    )?;
    let gap = checked(interest.checked_sub(premium), "rate")?
        .max(-p.c1)
        .min(p.c1);
    let raw = checked(premium.checked_add(gap), "rate")?;
    let rate = raw
        .max(-p.cap)
        .min(p.cap)
        .round_dp_with_strategy(RATE_DECIMALS, RoundingStrategy::MidpointNearestEven);
    Ok((interest, rate))
}

/// The funding state of a run.
#[derive(Debug, Clone)]
pub struct FundingEngine {
    params: FundingParams,
    /// Valid premium samples of the current interval, per perpetual.
    samples: BTreeMap<InstrumentId, Vec<Decimal>>,
}

impl FundingEngine {
    /// Appends the class A state: the premium samples of the current
    /// interval (the parameters are configuration).
    pub(crate) fn put_state(&self, out: &mut Vec<u8>) -> crate::checkpoint::codec::R<()> {
        // Every field, named: a new one breaks the build here until it is
        // classed (`docs/design/checkpoint.md` 1).
        let Self { params: _, samples } = self;
        crate::checkpoint::codec::Ck::put(samples, out)
    }

    /// Restores [`Self::put_state`].
    pub(crate) fn get_state(
        &mut self,
        d: &mut xynthex_types::xenc::Decoder<'_>,
    ) -> crate::checkpoint::codec::R<()> {
        self.samples = crate::checkpoint::codec::Ck::get(d)?;
        Ok(())
    }

    /// An engine for `perps`.
    ///
    /// # Errors
    ///
    /// [`FundingError::InvalidParam`].
    pub fn new(params: FundingParams, perps: &[InstrumentId]) -> Result<Self> {
        let (h, p) = (params.interval.0, params.premium_interval.0);
        if h == 0 || p == 0 || !h.is_multiple_of(p) {
            return Err(FundingError::InvalidParam(
                "the premium interval must divide H",
            ));
        }
        if params.impact_qty.0 == 0 {
            return Err(FundingError::InvalidParam("impact_qty"));
        }
        if params.c1 < Decimal::ZERO || params.cap < Decimal::ZERO {
            return Err(FundingError::InvalidParam("a clamp is negative"));
        }
        Ok(Self {
            params,
            samples: perps.iter().map(|id| (*id, Vec::new())).collect(),
        })
    }

    /// The first funding instant after `t0`: the grid of `H` from midnight
    /// UTC of the epoch, so 00:00, 08:00 and 16:00 for 8 h.
    ///
    /// # Errors
    ///
    /// [`FundingError::Arithmetic`].
    pub fn first_instant(&self, t0: SimTime) -> Result<SimTime> {
        let h = self.params.interval.0;
        (t0.0 / h)
            .checked_add(1)
            .and_then(|n| n.checked_mul(h))
            .map(SimTime)
            .ok_or(FundingError::Arithmetic("first funding instant"))
    }

    /// True if `t` is a premium sample instant.
    #[must_use]
    pub fn is_sample_instant(&self, t: SimTime) -> bool {
        t.0.is_multiple_of(self.params.premium_interval.0)
    }

    /// True if `t` is a funding instant.
    #[must_use]
    pub fn is_funding_instant(&self, t: SimTime) -> bool {
        t.0.is_multiple_of(self.params.interval.0)
    }

    /// Sub-step 2.4: one premium sample per perpetual at `t`, with the
    /// published index. A side without the impact depth makes it invalid.
    ///
    /// # Errors
    ///
    /// [`FundingError`].
    pub fn sample(&mut self, router: &Router, index: Decimal) -> Result<()> {
        if index <= Decimal::ZERO {
            return Err(FundingError::InvalidParam("index"));
        }
        let qty = self.params.impact_qty;
        for (id, samples) in &mut self.samples {
            let slot = router
                .slot(*id)
                .filter(|slot| slot.spec.spec().kind == InstrumentKind::Perpetual)
                .ok_or(FundingError::Book(*id))?;
            let tick = slot.spec.spec().tick;
            let impact = |side| -> Result<Option<Decimal>> {
                slot.book
                    .impact_ticks(side, qty)
                    .map_err(|_| FundingError::Arithmetic("impact price"))?
                    .map(|ticks| checked(ticks.checked_mul(tick), "impact price"))
                    .transpose()
            };
            let (Some(ibp), Some(iap)) = (impact(Side::Sell)?, impact(Side::Buy)?) else {
                continue;
            };
            samples.push(premium_sample(ibp, iap, index)?);
        }
        Ok(())
    }

    /// Sub-step 2.5: the funding of `perp` at `t_f`, after its sample at
    /// `t_f`, with the published `mark`. It starts the next interval.
    ///
    /// # Errors
    ///
    /// [`FundingError`].
    pub fn fund(
        &mut self,
        ledger: &Ledger,
        perp: InstrumentId,
        seq: Seq,
        t: SimTime,
        mark: Decimal,
    ) -> Result<FundingRecord> {
        let spec = ledger
            .instrument_spec(perp)
            .filter(|spec| spec.spec().kind == InstrumentKind::Perpetual)
            .ok_or(FundingError::Book(perp))?
            .spec();
        let samples = self
            .samples
            .get_mut(&perp)
            .ok_or(FundingError::Book(perp))?;
        let valid =
            u64::try_from(samples.len()).map_err(|_| FundingError::Arithmetic("samples"))?;
        let mut sum = Decimal::ZERO;
        for sample in samples.iter() {
            sum = checked(sum.checked_add(*sample), "premium mean")?;
        }
        let premium = if valid == 0 {
            Decimal::ZERO
        } else {
            checked(sum.checked_div(Decimal::from(valid)), "premium mean")?
        };
        samples.clear();
        let (interest, rate) = rate_of(&self.params, premium)?;
        let mut flows = Vec::new();
        // Longs pay when the rate is positive: `q` lots receive
        // `-Qc * M * mark * rate`.
        let amount_of = |q: i64| {
            Exact::product(
                &[
                    Factor::Int(-i128::from(q)),
                    Factor::Dec(spec.lot),
                    Factor::Dec(spec.contract_size),
                    Factor::Dec(mark),
                    Factor::Dec(rate),
                ],
                "funding",
            )
            .map_err(|_| FundingError::Arithmetic("funding flow"))
        };
        for ((account, id), position) in ledger.positions() {
            if *id != perp {
                continue;
            }
            // A hedged account's legs share the net flow (ADR 0028): a
            // matched pair pays nothing and still moves both.
            let legs = ledger
                .is_hedged(*account)
                .then(|| ledger.legs(*account, perp))
                .filter(|legs| !legs.is_flat());
            if position.q == 0 && legs.is_none() {
                continue;
            }
            flows.push(CcpFlow {
                account: *account,
                instrument: Some(perp),
                amount: amount_of(position.q)?,
                long: legs.map(|legs| amount_of(legs.long.q)).transpose()?,
            });
        }
        Ok(FundingRecord {
            instrument: perp,
            t,
            premium,
            valid_samples: valid,
            interest,
            rate,
            mark,
            input: LedgerInput::CcpFlows {
                seq,
                t,
                cause: Cause::Funding,
                refs: Refs::FundingInstant(t),
                flows,
            },
        })
    }
}
