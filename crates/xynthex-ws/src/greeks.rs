//! The Greeks the edge sends, priced on the asking request's or
//! connection's task, never on the hub thread (ADR 0024 sections 3, 4 and
//! 7): the positions' of REST and of the account view, and an option
//! mark's in market data. Each is priced only for who asks.

use std::collections::BTreeMap;

use xynthex_core::reference::MarkEvent;
use xynthex_gateway::positions::{
    GreekSet, OptionGreeks, PositionEconomics, greeks_of, linear_greeks, totals, unit_greeks,
};
use xynthex_types::{InstrumentId, ValidatedSpec};

use crate::wire::{MarkGreeks, Published};
use crate::wire_orders::{Greeks, PositionGreeks, UnderlyingGreeks};

fn set(g: &GreekSet) -> Greeks {
    Greeks {
        delta: g.delta.into(),
        gamma: g.gamma.into(),
        vega: g.vega.into(),
        theta: g.theta.into(),
    }
}

/// An option position's Greeks on the wire.
#[must_use]
pub fn position(g: &OptionGreeks) -> PositionGreeks {
    PositionGreeks {
        forward: g.forward.into(),
        iv: g.iv.map(Published::from),
        unit: set(&g.unit),
        position: set(&g.position),
    }
}

/// The portfolio's Greeks per underlying over `rows`: each option's, given
/// with its row (`None` for an option that could not be priced, which is
/// left out), and each linear position's delta.
pub fn portfolio<'a>(
    rows: impl IntoIterator<
        Item = (
            &'a PositionEconomics,
            &'a ValidatedSpec,
            Option<&'a OptionGreeks>,
        ),
    >,
) -> Vec<UnderlyingGreeks> {
    totals(rows.into_iter().filter_map(|(e, spec, g)| {
        let g = match g {
            Some(g) => g.position,
            None => linear_greeks(e, spec)?,
        };
        Some((e.underlying, g))
    }))
    .into_iter()
    .map(|u| {
        let g = set(&u.total);
        UnderlyingGreeks {
            underlying: u.underlying.to_string(),
            delta: g.delta,
            gamma: g.gamma,
            vega: g.vega,
            theta: g.theta,
        }
    })
    .collect()
}

/// Every row's Greeks, in the order of `rows`, and the portfolio's totals:
/// what the account view sends when it was asked for them.
#[must_use]
pub fn account(
    rows: &[PositionEconomics],
    specs: &BTreeMap<InstrumentId, ValidatedSpec>,
) -> (Vec<Option<PositionGreeks>>, Vec<UnderlyingGreeks>) {
    let priced: Vec<Option<OptionGreeks>> = rows
        .iter()
        .map(|e| greeks_of(e, specs.get(&e.instrument)?))
        .collect();
    let totals = portfolio(
        rows.iter()
            .zip(&priced)
            .filter_map(|(e, g)| Some((e, specs.get(&e.instrument)?, g.as_ref()))),
    );
    (
        priced.iter().map(|g| g.as_ref().map(position)).collect(),
        totals,
    )
}

/// An option's Greeks per unit at `mark`; `None` for any other kind or for
/// a mark published with no forward.
#[must_use]
pub fn mark(spec: &ValidatedSpec, mark: &MarkEvent) -> Option<MarkGreeks> {
    let g = unit_greeks(spec, mark.value, mark.t, mark.forward?.value)?;
    Some(MarkGreeks {
        forward: g.forward.into(),
        iv: g.iv.map(Published::from),
        delta: g.unit.delta.into(),
        gamma: g.unit.gamma.into(),
        vega: g.unit.vega.into(),
        theta: g.unit.theta.into(),
    })
}
