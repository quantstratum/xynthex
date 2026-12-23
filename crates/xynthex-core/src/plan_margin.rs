//! The core's M2 margin rule as a margin-rs [`AccountMargin`], so the
//! liquidation plan (ADR 0014 section 4 step 3) measures its target with
//! exactly the figures of the 2.8 view.
//!
//! Each position's `(im, mm)` is the ledger's own
//! (`Ledger::position_margin`, ECON 11.2): futures and perps at
//! `im_rate` and `mm_rate` of their notional, short options at the
//! `opt_im` / `opt_floor` formula with `mm = 0.75 * im`, long options and
//! spot at zero, each rounded up once to the cash quantum. The rule sums
//! them: no netting. Futures and perps expose their single tier, so the
//! plan's exact search runs on them; options expose none and are declared
//! monotone, so the plan bisects their levels.

use std::collections::BTreeMap;

use margin_rs::initial_margin::{
    AccountMargin, ExposurePosition, ExposureView, InitialMarginModel, MarginRequirement,
    PositionRequirement, ProductKind, RuleId,
};
use margin_rs::rules::MarginTier;
use margin_rs::{Asset, MarginError};
use rust_decimal::{Decimal, RoundingStrategy};
use xynthex_types::InstrumentId;

use crate::ledger::Ledger;
use crate::ledger::collateral::{MarginParams, Prices};

/// `value` plus `buffer` of it.
fn buffered(value: Decimal, buffer: Decimal) -> Result<Decimal, MarginError> {
    Decimal::ONE
        .checked_add(buffer)
        .and_then(|f| value.checked_mul(f))
        .ok_or_else(|| MarginError::arithmetic("maintenance buffer"))
}

/// The core rule over one ledger, its published prices and its margin
/// parameters.
pub(crate) struct CoreMargin<'a, P> {
    rule: RuleId,
    usdc: Asset,
    dp: u32,
    ledger: &'a Ledger,
    prices: &'a P,
    params: MarginParams,
    /// The cushion of the maintenance requirement
    /// ([`crate::liquidation::Target::MaintenanceBuffer`]); zero for none.
    /// `params` already has it in `mm_rate`: the plan's certificate allows
    /// one rounding of a linear margin, so it is never scaled after one.
    buffer: Decimal,
    /// The core instrument and its lot of every margin-rs id the plan sees.
    ids: BTreeMap<margin_rs::InstrumentId, (InstrumentId, Decimal)>,
}

impl<'a, P: Prices> CoreMargin<'a, P> {
    /// The rule `xynthex-m2/<version>` over `ledger` at `prices`, with cash
    /// at `dp` decimals, for the instruments of `ids`.
    pub(crate) fn new(
        ledger: &'a Ledger,
        prices: &'a P,
        params: &'a MarginParams,
        dp: u32,
        ids: BTreeMap<margin_rs::InstrumentId, (InstrumentId, Decimal)>,
        version: u32,
        buffer: Decimal,
    ) -> Result<Self, MarginError> {
        let mut params = *params;
        params.mm_rate = buffered(params.mm_rate, buffer)?;
        Ok(Self {
            rule: RuleId::new("xynthex-m2", version),
            usdc: Asset::new("USDC")?,
            dp,
            ledger,
            prices,
            params,
            buffer,
            ids,
        })
    }

    fn line(&self, position: &ExposurePosition) -> Result<PositionRequirement, MarginError> {
        let (id, lot) = self
            .ids
            .get(&position.instrument)
            .ok_or_else(|| MarginError::invalid_input("instrument", "not in the plan"))?;
        let lots = position
            .contracts
            .checked_div(*lot)
            .filter(|n| n.fract().is_zero())
            .and_then(|n| i64::try_from(n).ok())
            .ok_or_else(|| MarginError::invalid_input("contracts", "not a whole number of lots"))?;
        let (im, mm) = self
            .ledger
            .position_margin(*id, lots, self.prices, &self.params)
            .map_err(|_| MarginError::arithmetic("core position margin"))?;
        let mut maintenance = Decimal::from_i128_with_scale(mm, self.dp);
        if position.product == ProductKind::Option {
            maintenance = buffered(maintenance, self.buffer)?
                .round_dp_with_strategy(self.dp, RoundingStrategy::ToPositiveInfinity);
        }
        Ok(PositionRequirement {
            instrument: position.instrument.clone(),
            contracts: position.contracts,
            notional: None,
            slices: Vec::new(),
            initial: Decimal::from_i128_with_scale(im, self.dp),
            maintenance,
        })
    }
}

impl<P: Prices> InitialMarginModel for CoreMargin<'_, P> {
    fn rule(&self) -> &RuleId {
        &self.rule
    }

    fn requirement(&self, view: &ExposureView) -> Result<MarginRequirement, MarginError> {
        let positions = view
            .positions
            .iter()
            .map(|p| self.line(p))
            .collect::<Result<Vec<_>, _>>()?;
        let total = |f: fn(&PositionRequirement) -> Decimal| {
            positions.iter().try_fold(Decimal::ZERO, |acc, p| {
                acc.checked_add(f(p))
                    .ok_or_else(|| MarginError::arithmetic("total margin"))
            })
        };
        Ok(MarginRequirement {
            rule: self.rule.clone(),
            account: view.account.clone(),
            venue: view.venue.clone(),
            currency: self.usdc.clone(),
            initial: total(|p| p.initial)?,
            maintenance: total(|p| p.maintenance)?,
            positions,
        })
    }
}

impl<P: Prices> AccountMargin for CoreMargin<'_, P> {
    fn plan_cash_scale(&self) -> u32 {
        self.dp
    }

    /// Options: the rule margins each on its own and its margin falls
    /// linearly as a short is bought back (a long carries none), so the
    /// excess is monotone in the count closed and the plan bisects. Only
    /// the cash condition can break it (buying back costs cash); the plan
    /// stays valid then, every count being evaluated exactly.
    fn plan_monotone(&self, position: &ExposurePosition) -> bool {
        position.product == ProductKind::Option
    }

    /// The single tier of a future or perp; none for an option.
    fn plan_tiers(&self, position: &ExposurePosition) -> Option<Vec<MarginTier>> {
        matches!(
            position.product,
            ProductKind::LinearFuture | ProductKind::LinearPerpetual
        )
        .then(|| {
            vec![MarginTier {
                floor: Decimal::ZERO,
                initial_rate: self.params.im_rate,
                maintenance_rate: self.params.mm_rate,
            }]
        })
    }
}
