//! The run's fee schedules and margin parameters on the wire (XM8-14;
//! gateway.md 13.8.1, ECON 10.4 and 11.2).
//!
//! They are run constants, one fee schedule per instrument class (linear:
//! spot, futures and perp; option), so they go once in the `welcome` and
//! in `GET /api/v1/run`, not on every definition. With them a client
//! computes a pre-trade fee, the linear margin requirement and the
//! collateral after an order with the ledger's own rounding.

use serde::{Deserialize, Serialize};
use xynthex_core::ledger::collateral::MarginParams;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::scenario_margin::MarginRule;

use crate::wire::Published;

/// The `economics` object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(description = "The run's fee schedules and margin parameters: run constants.")]
pub struct Economics {
    /// The fee schedules, one per instrument class.
    pub fees: Fees,
    /// The margin rule and its parameters.
    pub margin: Margin,
}

/// One schedule per instrument class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Fees {
    /// Spot, futures and perp.
    pub linear: Fee,
    /// Options.
    pub option: Fee,
}

/// A fee schedule `(maker_bps, taker_bps, basis)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Fee {
    /// Maker rate in basis points; negative is a rebate.
    pub maker_bps: Published,
    /// Taker rate in basis points.
    pub taker_bps: Published,
    /// `notional`, `underlyingCapped` or `premium`.
    #[schema(value_type = crate::openapi::FeeBasis)]
    pub basis: String,
    /// The cap as a fraction of the premium, for `underlyingCapped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub cap: Option<Published>,
}

/// `margin.rule` and the rates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Margin {
    /// The rule id, `name/version`.
    pub rule: String,
    /// Futures and perp IM rate (M2 rule).
    pub im_rate: Published,
    /// Futures and perp MM rate (M2 rule).
    pub mm_rate: Published,
    /// Short option rate on the index (M2 rule).
    pub opt_im: Published,
    /// Short option floor on the index (M2 rule).
    pub opt_floor: Published,
    /// The scenario grids and floors, under the scenario rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub pm: Option<Pm>,
}

/// `pm.*` (ADR 0014 section 6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(description = "The scenario (portfolio margin) rule's grids and floors.")]
pub struct Pm {
    /// Price moves of the `im` scenarios.
    pub im_price_moves: Vec<Published>,
    /// Price moves of the `mm` scenarios.
    pub mm_price_moves: Vec<Published>,
    /// Volatility moves.
    pub vol_moves: Vec<Published>,
    /// Rate of `F` in `im`.
    pub short_option_floor_im: Published,
    /// Rate of `F` in `mm`.
    pub short_option_floor_mm: Published,
    /// Rate of `G` in `im`.
    pub linear_spread_floor_im: Published,
    /// Rate of `G` in `mm`.
    pub linear_spread_floor_mm: Published,
}

fn fee(s: &FeeSchedule) -> Fee {
    let (basis, cap) = match s.basis {
        FeeBasis::Notional => ("notional", None),
        FeeBasis::UnderlyingCapped { cap } => ("underlyingCapped", Some(cap.into())),
        FeeBasis::Premium => ("premium", None),
    };
    Fee {
        maker_bps: s.maker_bps.into(),
        taker_bps: s.taker_bps.into(),
        basis: basis.to_owned(),
        cap,
    }
}

impl Economics {
    /// The wire form of the run's schedules and margin parameters.
    #[must_use]
    pub fn new(
        linear: &FeeSchedule,
        option: &FeeSchedule,
        params: &MarginParams,
        rule: &MarginRule,
    ) -> Self {
        let list = |v: &[xynthex_types::Decimal]| v.iter().map(|d| Published::from(*d)).collect();
        Self {
            fees: Fees {
                linear: fee(linear),
                option: fee(option),
            },
            margin: Margin {
                rule: rule.id().to_owned(),
                im_rate: params.im_rate.into(),
                mm_rate: params.mm_rate.into(),
                opt_im: params.opt_im.into(),
                opt_floor: params.opt_floor.into(),
                pm: rule.pm().map(|p| Pm {
                    im_price_moves: list(&p.im_price_moves),
                    mm_price_moves: list(&p.mm_price_moves),
                    vol_moves: list(&p.vol_moves),
                    short_option_floor_im: p.short_option_floor_im.into(),
                    short_option_floor_mm: p.short_option_floor_mm.into(),
                    linear_spread_floor_im: p.linear_spread_floor_im.into(),
                    linear_spread_floor_mm: p.linear_spread_floor_mm.into(),
                }),
            },
        }
    }
}
