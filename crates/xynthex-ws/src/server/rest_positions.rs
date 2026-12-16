//! REST positions (issue #38, ADR 0024; gateway.md 13.8.3): `GET
//! /api/v1/positions` and `GET /api/v1/positions/{positionId}`.
//!
//! Both read the account's last released collateral view from the hub
//! ([`HubRequest::Positions`]): its rows carry each open position's ledger
//! counters, entry price, unrealised PnL at the mark and margin, priced
//! when the view's input was committed, and its `seq` and `t` say what the
//! answer is current to. Filters, paging and Greeks are worked here, off
//! the hub's thread; an option's Greeks are priced only when
//! `includeGreeks=true` asks for them.
//!
//! A `positionId` is the instrument id in decimal: one net position per
//! account and instrument (one way mode). It is opaque to clients and
//! stable for the run; a hedge mode (issue #35) would add a side suffix,
//! `"<instrument>:long"`, without changing the ids of one way accounts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::mpsc::sync_channel;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

use utoipa::IntoParams;
use xynthex_gateway::hub::{HubRequest, PositionsState};
use xynthex_gateway::positions::{GreekSet, OptionGreeks, PositionEconomics, greeks_of, totals};
use xynthex_gateway::s1::S1;
use xynthex_types::{AssetCode, InstrumentId, InstrumentKind, ValidatedSpec};

use super::{Rejection, Shared, ask, error, role};
use crate::config::Role;
use crate::openapi::shapes::ErrorBody;
use crate::wire::{Digits, Published};
use crate::wire_orders::{
    Greeks, PositionAnswer, PositionGreeks, PositionView, PositionsAnswer, Signed, UnderlyingGreeks,
};

/// Positions per page by default.
pub(crate) const DEFAULT_LIMIT: usize = 100;
/// Most positions per page.
pub(crate) const MAX_LIMIT: usize = 1_000;
/// Most ids one request may name (`positionId` and `ids` together).
pub(crate) const MAX_IDS: usize = 200;

/// Query of `GET /api/v1/positions` (documentation of the parameters; the
/// handler reads the pairs, so `positionId` may repeat).
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation of the query
pub(crate) struct PositionsQuery {
    /// Only the position in this instrument id.
    instrument: Option<u32>,
    /// Only positions on this underlying: its asset code (`XYZ`) or the id
    /// of an instrument on it.
    underlying: Option<String>,
    /// Only positions of this kind: `spot`, `future`, `perpetual` or
    /// `option`.
    kind: Option<String>,
    /// Only these positions; repeat the parameter for several. With `ids`,
    /// at most 200 ids in all. Ids with no open position are listed in
    /// `missing`.
    #[param(rename = "positionId")]
    position_id: Option<Vec<String>>,
    /// Only these positions, comma separated (`ids=0,9`), as `positionId`.
    ids: Option<String>,
    /// Most positions returned, 1 to 1,000; 100 by default.
    limit: Option<u32>,
    /// The `next` of the previous page; the first page without it.
    cursor: Option<String>,
    /// `true` prices each option position's Greeks and adds the totals per
    /// underlying; `false` (the default) leaves them out.
    #[param(rename = "includeGreeks")]
    include_greeks: Option<bool>,
}

/// Query of `GET /api/v1/positions/{positionId}`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation of the query
pub(crate) struct PositionQuery {
    /// `true` prices an option's Greeks; `false` by default.
    #[param(rename = "includeGreeks")]
    include_greeks: Option<bool>,
}

/// An underlying filter: an asset code, or an instrument on it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Underlying {
    Code(AssetCode),
    Of(InstrumentId),
}

/// A kind filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Spot,
    Future,
    Perpetual,
    Option,
}

impl Kind {
    fn parse(v: &str) -> Option<Self> {
        Some(match v {
            "spot" => Self::Spot,
            "future" => Self::Future,
            "perpetual" => Self::Perpetual,
            "option" => Self::Option,
            _ => return None,
        })
    }

    const fn of(kind: InstrumentKind) -> Self {
        match kind {
            InstrumentKind::Spot => Self::Spot,
            InstrumentKind::Future => Self::Future,
            InstrumentKind::Perpetual => Self::Perpetual,
            InstrumentKind::Option { .. } => Self::Option,
        }
    }
}

/// A parsed `GET /api/v1/positions` query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Selection {
    instrument: Option<InstrumentId>,
    underlying: Option<Underlying>,
    kind: Option<Kind>,
    /// The requested ids, in request order, without repeats.
    ids: Option<Vec<String>>,
    limit: usize,
    /// Rows after this instrument.
    after: Option<InstrumentId>,
    greeks: bool,
}

/// A position id's instrument; `None` for a string that names none.
fn instrument_of(id: &str) -> Option<InstrumentId> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    id.parse().ok().map(InstrumentId)
}

fn flag(v: &str) -> Option<bool> {
    match v {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

impl Selection {
    /// Parses the query pairs; `None` for one that is not this route's
    /// (`400 Unsupported`). Unknown parameters are ignored.
    pub(crate) fn parse(pairs: &[(String, String)]) -> Option<Self> {
        let mut single: BTreeMap<&str, &str> = BTreeMap::new();
        let mut ids: Option<Vec<String>> = None;
        for (k, v) in pairs {
            match k.as_str() {
                "positionId" => ids.get_or_insert_with(Vec::new).push(v.clone()),
                "ids" => ids
                    .get_or_insert_with(Vec::new)
                    .extend(v.split(',').filter(|s| !s.is_empty()).map(str::to_owned)),
                "instrument" | "underlying" | "kind" | "limit" | "cursor" | "includeGreeks" => {
                    let twice = single.insert(k.as_str(), v.as_str()).is_some();
                    if twice {
                        return None;
                    }
                }
                _ => {}
            }
        }
        if let Some(list) = &mut ids {
            let mut seen = BTreeSet::new();
            list.retain(|id| seen.insert(id.clone()));
            if list.len() > MAX_IDS {
                return None;
            }
        }
        let instrument = match single.get("instrument") {
            Some(v) => Some(InstrumentId(v.parse().ok()?)),
            None => None,
        };
        let underlying = match single.get("underlying") {
            Some(v) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => {
                Some(Underlying::Of(InstrumentId(v.parse().ok()?)))
            }
            Some(v) => Some(Underlying::Code(
                AssetCode::new(&v.to_ascii_uppercase()).ok()?,
            )),
            None => None,
        };
        let kind = match single.get("kind") {
            Some(v) => Some(Kind::parse(v)?),
            None => None,
        };
        let limit = match single.get("limit") {
            Some(v) => {
                let n: usize = v.parse().ok()?;
                if !(1..=MAX_LIMIT).contains(&n) {
                    return None;
                }
                n
            }
            None => DEFAULT_LIMIT,
        };
        let after = match single.get("cursor") {
            Some(v) => Some(instrument_of(v)?),
            None => None,
        };
        let greeks = match single.get("includeGreeks") {
            Some(v) => flag(v)?,
            None => false,
        };
        Some(Self {
            instrument,
            underlying,
            kind,
            ids,
            limit,
            after,
            greeks,
        })
    }

    fn matches(
        &self,
        e: &PositionEconomics,
        spec: &ValidatedSpec,
        specs: &BTreeMap<InstrumentId, ValidatedSpec>,
        wanted: Option<&BTreeSet<InstrumentId>>,
    ) -> bool {
        if self.instrument.is_some_and(|i| i != e.instrument) {
            return false;
        }
        if wanted.is_some_and(|w| !w.contains(&e.instrument)) {
            return false;
        }
        if self.kind.is_some_and(|k| k != Kind::of(spec.spec().kind)) {
            return false;
        }
        match &self.underlying {
            None => true,
            Some(Underlying::Code(c)) => spec.spec().underlying == *c,
            Some(Underlying::Of(i)) => specs
                .get(i)
                .is_some_and(|s| s.spec().underlying == spec.spec().underlying),
        }
    }
}

fn greek_set(g: &GreekSet) -> Greeks {
    Greeks {
        delta: g.delta.into(),
        gamma: g.gamma.into(),
        vega: g.vega.into(),
        theta: g.theta.into(),
    }
}

fn position_greeks(g: &OptionGreeks) -> PositionGreeks {
    PositionGreeks {
        forward: g.forward.into(),
        iv: g.iv.map(Published::from),
        unit: greek_set(&g.unit),
        position: greek_set(&g.position),
    }
}

/// One row: the view's economics with its margin and, when priced, its
/// Greeks.
fn row(
    e: &PositionEconomics,
    margins: &BTreeMap<InstrumentId, (i128, i128)>,
    greeks: Option<&OptionGreeks>,
) -> PositionView {
    let mut v = crate::account::position_view(e);
    if let Some((im, mm)) = margins.get(&e.instrument) {
        v.im = Some(Signed(*im));
        v.mm = Some(Signed(*mm));
    }
    v.greeks = greeks.map(position_greeks);
    v
}

/// The answer of `GET /api/v1/positions` for `sel` from `state`.
pub(crate) fn select(state: &PositionsState, sel: &Selection) -> PositionsAnswer {
    let (seq, t, rows, margins): (u64, u64, &[PositionEconomics], _) = match &state.view {
        Some(h) => (
            h.seq,
            h.t.0,
            &h.positions,
            h.margins
                .iter()
                .map(|(i, im, mm)| (*i, (*im, *mm)))
                .collect::<BTreeMap<_, _>>(),
        ),
        None => (0, 0, &[], BTreeMap::new()),
    };
    let wanted: Option<BTreeSet<InstrumentId>> = sel
        .ids
        .as_ref()
        .map(|ids| ids.iter().filter_map(|id| instrument_of(id)).collect());
    let missing = sel.ids.as_ref().map_or_else(Vec::new, |ids| {
        ids.iter()
            .filter(|id| instrument_of(id).is_none_or(|i| rows.iter().all(|r| r.instrument != i)))
            .cloned()
            .collect()
    });
    let specs = &state.specs;
    let selected: Vec<(&PositionEconomics, &ValidatedSpec)> = rows
        .iter()
        .filter_map(|e| Some((e, specs.get(&e.instrument)?)))
        .filter(|(e, spec)| sel.matches(e, spec, specs, wanted.as_ref()))
        .collect();
    // Greeks of every selected position, for the totals; none unless asked.
    let greeks: BTreeMap<InstrumentId, OptionGreeks> = if sel.greeks {
        selected
            .iter()
            .filter_map(|(e, spec)| Some((e.instrument, greeks_of(e, spec)?)))
            .collect()
    } else {
        BTreeMap::new()
    };
    let mut page = selected
        .iter()
        .filter(|(e, _)| sel.after.is_none_or(|a| e.instrument > a))
        .peekable();
    let mut positions = Vec::new();
    while positions.len() < sel.limit {
        let Some((e, _)) = page.next() else {
            break;
        };
        positions.push(row(e, &margins, greeks.get(&e.instrument)));
    }
    let next = page
        .peek()
        .and(positions.last())
        .map(|last| last.position_id.clone());
    let totals = sel.greeks.then(|| {
        totals(
            selected
                .iter()
                .filter_map(|(e, _)| Some((e.underlying, greeks.get(&e.instrument)?))),
        )
        .into_iter()
        .map(|u| {
            let g = greek_set(&u.total);
            UnderlyingGreeks {
                underlying: u.underlying.to_string(),
                delta: g.delta,
                gamma: g.gamma,
                vega: g.vega,
                theta: g.theta,
            }
        })
        .collect()
    });
    PositionsAnswer {
        seq: Digits(seq),
        t: Digits(t),
        positions,
        next,
        missing,
        greeks: totals,
    }
}

/// The answer of `GET /api/v1/positions/{positionId}`; `None` when the
/// view holds no such open position.
pub(crate) fn one(state: &PositionsState, id: &str, greeks: bool) -> Option<PositionAnswer> {
    let instrument = instrument_of(id)?;
    let h = state.view.as_ref()?;
    let e = h.positions.iter().find(|e| e.instrument == instrument)?;
    let margins = h
        .margins
        .iter()
        .filter(|(i, ..)| *i == instrument)
        .map(|(i, im, mm)| (*i, (*im, *mm)))
        .collect();
    let g = greeks
        .then(|| greeks_of(e, state.specs.get(&instrument)?))
        .flatten();
    Some(PositionAnswer {
        seq: Digits(h.seq),
        t: Digits(h.t.0),
        position: row(e, &margins, g.as_ref()),
    })
}

/// Asks the hub for the account's positions state.
async fn state_of(s: &Shared, headers: &HeaderMap) -> Result<PositionsState, Rejection> {
    let account = match role(s, headers) {
        Ok(Role::Account { account, .. }) => account,
        Ok(Role::Operator { .. }) => {
            return Err(Box::new(error(
                StatusCode::FORBIDDEN,
                S1::NotExternal.name(),
            )));
        }
        Err(e) => return Err(e),
    };
    let (tx, rx) = sync_channel(1);
    if s.hub
        .request(HubRequest::Positions { account, reply: tx })
        .is_err()
    {
        return Err(Box::new(error(
            StatusCode::SERVICE_UNAVAILABLE,
            &s.hub_refusal(),
        )));
    }
    match ask(rx, s.cfg.hub_answer_timeout).await {
        Some(Some(state)) => Ok(state),
        Some(None) => Err(Box::new(error(
            StatusCode::FORBIDDEN,
            S1::NotExternal.name(),
        ))),
        None => Err(Box::new(error(
            StatusCode::SERVICE_UNAVAILABLE,
            &s.hub_refusal(),
        ))),
    }
}

/// `GET /api/v1/positions`.
#[utoipa::path(
    get,
    path = "/api/v1/positions",
    tag = "Account",
    operation_id = "listPositions",
    summary = "The account's open positions, with their economics and margin",
    description = "The token's account's open positions at its last released collateral view, in instrument order, a page at a time: each with its lots, the ledger's `basis`, `realised`, `fees` and `funding` (cash quanta), its average entry price, its unrealised PnL at the instrument's last mark and its margin under the M2 rule. `seq` and `t` are the view's: an unchanged `seq` means nothing changed. Filters combine (all must hold): `instrument`, `underlying`, `kind`, and a list of ids (`positionId`, repeated, or `ids`, comma separated; at most 200 in all), of which those with no open position are listed in `missing` (the request does not fail for them). The next page is `cursor` set to the answer's `next`, with the same filters. With `includeGreeks=true` each option position carries its Black-76 Greeks (per unit and per position) and the answer the totals per underlying of every selected position, all pages; Greeks are priced only then. A `positionId` is opaque and stable for the run: the instrument id today. There is no account parameter.",
    params(PositionsQuery),
    responses(
        (status = 200, description = "One page of positions.", body = PositionsAnswer),
        (status = 400, description = "A parameter that is not valid (an unknown `kind`, a `limit` out of range, a `cursor` not from an answer, a repeated single parameter, more than 200 ids): `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account, or the account has no collateral views: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 503, description = "The server could not ask the venue in time, or the run is over: `IngressFull:hub`, `RunEnded:sealing`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_positions(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(q): Query<Vec<(String, String)>>,
) -> Response {
    let state = match state_of(&s, &headers).await {
        Ok(state) => state,
        Err(r) => return *r,
    };
    let Some(sel) = Selection::parse(&q) else {
        return error(StatusCode::BAD_REQUEST, S1::Unsupported.name());
    };
    axum::Json(select(&state, &sel)).into_response()
}

/// `GET /api/v1/positions/{positionId}`.
#[utoipa::path(
    get,
    path = "/api/v1/positions/{positionId}",
    tag = "Account",
    operation_id = "getPosition",
    summary = "One open position",
    description = "One open position of the token's account at its last released collateral view (`seq`, `t`), as a row of `GET /api/v1/positions`. With `includeGreeks=true` an option carries its Greeks. A flat position, or an id that names none, is `UnknownPosition`.",
    params(("positionId" = String, Path, description = "The position's id, as `positionId` in a row."), PositionQuery),
    responses(
        (status = 200, description = "The position.", body = PositionAnswer),
        (status = 400, description = "`includeGreeks` is not `true` or `false`: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account, or the account has no collateral views: `NotExternal`; or the key lacks the `trade` scope: `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "No open position of the account has this id: `UnknownPosition`.", body = ErrorBody, example = json!({"reason": "UnknownPosition"})),
        (status = 503, description = "The server could not ask the venue in time, or the run is over: `IngressFull:hub`, `RunEnded:sealing`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_position(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<Vec<(String, String)>>,
) -> Response {
    let state = match state_of(&s, &headers).await {
        Ok(state) => state,
        Err(r) => return *r,
    };
    let mut greeks = None;
    for (k, v) in &q {
        if k == "includeGreeks" {
            match (greeks, flag(v)) {
                (None, Some(g)) => greeks = Some(g),
                _ => return error(StatusCode::BAD_REQUEST, S1::Unsupported.name()),
            }
        }
    }
    match one(&state, &id, greeks.unwrap_or(false)) {
        Some(answer) => axum::Json(answer).into_response(),
        None => error(StatusCode::NOT_FOUND, S1::UnknownPosition.name()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_core::ledger::Position;
    use xynthex_core::ledger::collateral::{AccountState, CollateralView};
    use xynthex_gateway::feeds::HeldCollateral;
    use xynthex_gateway::positions::{MarkForward, economics_of};
    use xynthex_types::{
        AccountId, CashQuantum, DatedTerms, Decimal, FeeScheduleId, InstrumentSpec, Lots,
        OptionRight, SimDuration, SimTime,
    };

    const DAY: u64 = 86_400_000_000_000;

    fn d(v: &str) -> Decimal {
        v.parse().unwrap()
    }

    fn spec(id: u32, underlying: &str, kind: InstrumentKind) -> ValidatedSpec {
        let dated = (kind != InstrumentKind::Spot && kind != InstrumentKind::Perpetual).then_some(
            DatedTerms {
                expiry: SimTime(DAY * 365 / 4),
                listing_time: SimTime(0),
                settlement_window: SimDuration(DAY),
                date_key: None,
            },
        );
        let mut s = InstrumentSpec {
            id: InstrumentId(id),
            symbol: String::new(),
            kind,
            underlying: AssetCode::new(underlying).unwrap(),
            quote: AssetCode::new("USDC").unwrap(),
            settlement: AssetCode::new("USDC").unwrap(),
            contract_size: d("1"),
            tick: d("0.01"),
            lot: d(if kind == InstrumentKind::Spot {
                "1"
            } else {
                "0.1"
            }),
            min_qty: Lots(1),
            max_qty: Lots(1_000_000),
            fee_schedule: FeeScheduleId(1),
            dated,
        };
        s.symbol = s.canonical_symbol().unwrap();
        s.validate(CashQuantum::MICRO).unwrap()
    }

    /// Instruments 0 (XYZ spot), 1 (XYZ perpetual), 2 and 3 (XYZ calls),
    /// 4 (ABC perpetual); positions in 0, 1, 2, 3, 4; margins on 1 and 4.
    fn state() -> PositionsState {
        let call = |id, strike| {
            spec(
                id,
                "XYZ",
                InstrumentKind::Option {
                    strike,
                    right: OptionRight::Call,
                },
            )
        };
        let specs: BTreeMap<InstrumentId, ValidatedSpec> = [
            spec(0, "XYZ", InstrumentKind::Spot),
            spec(1, "XYZ", InstrumentKind::Perpetual),
            call(2, 100),
            call(3, 110),
            spec(4, "ABC", InstrumentKind::Perpetual),
        ]
        .into_iter()
        .map(|s| (s.spec().id, s))
        .collect();
        let f = MarkForward {
            t: SimTime(0),
            forward: d("100"),
        };
        let (c100, _) = xynthex_kernels_prices(d("100"), d("100"), d("0.8"), d("0.25"));
        let (c110, _) = xynthex_kernels_prices(d("100"), d("110"), d("0.8"), d("0.25"));
        let pos = |q: i64, basis: i128| Position {
            q,
            basis,
            ..Position::default()
        };
        let positions = vec![
            economics_of(
                InstrumentId(0),
                pos(2, 200_000_000),
                &specs[&InstrumentId(0)],
                Some(d("101")),
                None,
            ),
            economics_of(
                InstrumentId(1),
                pos(-3, -30_000_000),
                &specs[&InstrumentId(1)],
                Some(d("99")),
                None,
            ),
            economics_of(
                InstrumentId(2),
                pos(10, 15_000_000),
                &specs[&InstrumentId(2)],
                Some(c100),
                Some(f),
            ),
            economics_of(
                InstrumentId(3),
                pos(-10, -10_000_000),
                &specs[&InstrumentId(3)],
                Some(c110),
                Some(f),
            ),
            economics_of(
                InstrumentId(4),
                pos(1, 5_000_000),
                &specs[&InstrumentId(4)],
                Some(d("50")),
                None,
            ),
        ];
        PositionsState {
            view: Some(Arc::new(HeldCollateral {
                seq: 42,
                t: SimTime(7),
                view: CollateralView {
                    account: AccountId(7),
                    cash_usdc: 0,
                    xyz: 0,
                    equity: 0,
                    collateral: 0,
                    im: 350,
                    mm: 175,
                    state: AccountState::Healthy,
                    debt: 0,
                },
                margins: vec![(InstrumentId(1), 300, 150), (InstrumentId(4), 50, 25)],
                positions,
            })),
            specs: Arc::new(specs),
        }
    }

    fn xynthex_kernels_prices(
        f: Decimal,
        k: Decimal,
        s: Decimal,
        t: Decimal,
    ) -> (Decimal, Decimal) {
        xynthex_kernels::b76::prices(f, k, s, t).unwrap()
    }

    fn q(pairs: &[(&str, &str)]) -> Option<Selection> {
        let v: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Selection::parse(&v)
    }

    fn ids(a: &PositionsAnswer) -> Vec<&str> {
        a.positions.iter().map(|p| p.position_id.as_str()).collect()
    }

    #[test]
    fn filters_combine_and_margins_ride_on_the_rows() {
        let s = state();
        let all = select(&s, &q(&[]).unwrap());
        assert_eq!((all.seq, all.t), (Digits(42), Digits(7)));
        assert_eq!(ids(&all), ["0", "1", "2", "3", "4"]);
        assert_eq!(all.next, None);
        assert!(all.greeks.is_none() && all.positions.iter().all(|p| p.greeks.is_none()));
        assert_eq!(all.positions[1].im, Some(Signed(300)));
        assert_eq!(all.positions[1].mm, Some(Signed(150)));
        assert_eq!(all.positions[0].im, None, "spot has no margin");
        let xyz = select(&s, &q(&[("underlying", "xyz")]).unwrap());
        assert_eq!(ids(&xyz), ["0", "1", "2", "3"]);
        let by_id = select(&s, &q(&[("underlying", "4")]).unwrap());
        assert_eq!(ids(&by_id), ["4"]);
        let opts = select(
            &s,
            &q(&[("kind", "option"), ("underlying", "XYZ")]).unwrap(),
        );
        assert_eq!(ids(&opts), ["2", "3"]);
        let one = select(&s, &q(&[("instrument", "1")]).unwrap());
        assert_eq!(ids(&one), ["1"]);
        for bad in [
            vec![("kind", "swap")],
            vec![("limit", "0")],
            vec![("limit", "1001")],
            vec![("cursor", "x")],
            vec![("includeGreeks", "yes")],
            vec![("instrument", "1"), ("instrument", "2")],
        ] {
            assert!(q(&bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn ids_list_and_missing() {
        let s = state();
        let a = select(
            &s,
            &q(&[("positionId", "3"), ("ids", "1,77,x"), ("positionId", "3")]).unwrap(),
        );
        assert_eq!(ids(&a), ["1", "3"]);
        assert_eq!(a.missing, ["77", "x"]);
        // A filter narrows the ids; one filtered out is not missing.
        let b = select(&s, &q(&[("ids", "1,2"), ("kind", "option")]).unwrap());
        assert_eq!(ids(&b), ["2"]);
        assert!(b.missing.is_empty());
        let many: Vec<String> = (0..=MAX_IDS).map(|i| i.to_string()).collect();
        assert!(q(&[("ids", many.join(",").as_str())]).is_none());
    }

    #[test]
    fn pages_follow_the_cursor() {
        let s = state();
        let p1 = select(&s, &q(&[("limit", "2")]).unwrap());
        assert_eq!(ids(&p1), ["0", "1"]);
        let c = p1.next.clone().unwrap();
        let p2 = select(&s, &q(&[("limit", "2"), ("cursor", &c)]).unwrap());
        assert_eq!(ids(&p2), ["2", "3"]);
        let c = p2.next.clone().unwrap();
        let p3 = select(&s, &q(&[("limit", "2"), ("cursor", &c)]).unwrap());
        assert_eq!(ids(&p3), ["4"]);
        assert_eq!(p3.next, None);
    }

    /// Greeks only when asked for; the totals cover every selected
    /// position, not only the page.
    #[test]
    fn greeks_on_request_with_totals_over_the_selection() {
        let s = state();
        let page = select(
            &s,
            &q(&[("includeGreeks", "true"), ("limit", "3")]).unwrap(),
        );
        assert_eq!(ids(&page), ["0", "1", "2"]);
        assert!(page.positions[0].greeks.is_none() && page.positions[1].greeks.is_none());
        let g2 = page.positions[2].greeks.clone().unwrap();
        let full = select(&s, &q(&[("includeGreeks", "true")]).unwrap());
        let g3 = full.positions[3].greeks.clone().unwrap();
        let totals = page.greeks.unwrap();
        assert_eq!(totals.len(), 1, "XYZ only: ABC holds no option");
        assert_eq!(totals[0].underlying, "XYZ");
        let sum = d(g2.position.delta.as_str()) + d(g3.position.delta.as_str());
        assert_eq!(d(totals[0].delta.as_str()), sum);
        // One lot of 0.1 times 10: a position of one unit.
        assert_eq!(g2.position.delta, g2.unit.delta);
        let single = one(&s, "2", true).unwrap();
        assert_eq!(single.position.greeks, Some(g2));
        assert!(one(&s, "2", false).unwrap().position.greeks.is_none());
        assert!(one(&s, "77", false).is_none());
        assert!(one(&s, "x", false).is_none());
    }

    #[test]
    fn no_view_yet_answers_empty() {
        let s = PositionsState {
            view: None,
            specs: Arc::new(BTreeMap::new()),
        };
        let a = select(&s, &q(&[("ids", "1")]).unwrap());
        assert_eq!((a.seq, a.positions.len()), (Digits(0), 0));
        assert_eq!(a.missing, ["1"]);
        assert!(one(&s, "1", false).is_none());
    }
}
