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
//! account and instrument. A derivative of an account in hedge mode (ADR
//! 0028) has one row per open leg instead, `"<instrument>:long"` and
//! `"<instrument>:short"`. It is opaque to clients and stable for the run.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::mpsc::sync_channel;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

use utoipa::IntoParams;
use xynthex_core::ledger::PositionSide;
use xynthex_gateway::hub::{HubRequest, PositionsState};
use xynthex_gateway::positions::{
    GreekSet, OptionGreeks, PositionEconomics, greeks_of, linear_greeks, totals,
};
use xynthex_gateway::s1::S1;
use xynthex_types::{AssetCode, InstrumentId, InstrumentKind, ValidatedSpec};

use super::{BadParam, Rejection, Shared, ask, error, role};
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
    /// `option`, in any case (`Option`, as `GET /api/v1/instruments`
    /// writes it, is `option`).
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
    /// `true` prices each option position's Greeks and adds `greeks`, the
    /// portfolio's totals per underlying (options and the delta of spot,
    /// future and perpetual positions); `false` (the default) leaves them
    /// out. Exactly `true` or `false`.
    #[param(rename = "includeGreeks")]
    include_greeks: Option<bool>,
}

/// Query of `GET /api/v1/positions/{positionId}`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation of the query
pub(crate) struct PositionQuery {
    /// `true` prices an option's Greeks; `false` by default. Exactly
    /// `true` or `false`.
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
    /// A kind in any case: `/instruments` writes `Option`.
    fn parse(v: &str) -> Option<Self> {
        Some(match v.to_ascii_lowercase().as_str() {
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
    /// Rows after this one.
    after: Option<Key>,
    greeks: bool,
}

/// What a position id names: an instrument, and the leg for one of an
/// account in hedge mode. The rows go in its order.
pub(crate) type Key = (InstrumentId, Option<PositionSide>);

/// A position id's key; `None` for a string that is not a position id's
/// shape: the instrument id in decimal, then nothing, `:long` or `:short`.
pub(crate) fn key_of(id: &str) -> Option<Key> {
    let (number, leg) = match id.split_once(':') {
        None => (id, None),
        Some((n, "long")) => (n, Some(PositionSide::Long)),
        Some((n, "short")) => (n, Some(PositionSide::Short)),
        Some(_) => return None,
    };
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number.parse().ok().map(|n| (InstrumentId(n), leg))
}

const fn key(e: &PositionEconomics) -> Key {
    (e.instrument, e.leg)
}

/// The net lots of `instrument` over its rows.
fn net(rows: &[PositionEconomics], instrument: InstrumentId) -> i64 {
    rows.iter()
        .filter(|e| e.instrument == instrument)
        .fold(0, |sum, e| sum.saturating_add(e.position.q))
}

/// The parameters that may be given once.
const SINGLE: [&str; 6] = [
    "instrument",
    "underlying",
    "kind",
    "limit",
    "cursor",
    "includeGreeks",
];

/// `includeGreeks` that is not `true` or `false`.
const INCLUDE_GREEKS: BadParam = BadParam::new("includeGreeks", "true or false");

fn flag(v: &str) -> Option<bool> {
    match v {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

impl Selection {
    /// Parses the query pairs; the first parameter that is not valid
    /// (`400 Unsupported` naming it). Unknown parameters are ignored.
    pub(crate) fn parse(pairs: &[(String, String)]) -> Result<Self, BadParam> {
        let mut single: BTreeMap<&str, &str> = BTreeMap::new();
        let mut ids: Option<Vec<String>> = None;
        let mut ids_param = "positionId";
        for (k, v) in pairs {
            match k.as_str() {
                "positionId" => ids.get_or_insert_with(Vec::new).push(v.clone()),
                "ids" => {
                    ids_param = "ids";
                    ids.get_or_insert_with(Vec::new)
                        .extend(v.split(',').filter(|s| !s.is_empty()).map(str::to_owned));
                }
                k => {
                    let Some(name) = SINGLE.iter().copied().find(|n| *n == k) else {
                        continue;
                    };
                    if single.insert(name, v.as_str()).is_some() {
                        return Err(BadParam::new(name, "given more than once"));
                    }
                }
            }
        }
        if let Some(list) = &mut ids {
            let mut seen = BTreeSet::new();
            list.retain(|id| seen.insert(id.clone()));
            if list.len() > MAX_IDS {
                return Err(BadParam::new(
                    ids_param,
                    "at most 200 ids, positionId and ids together",
                ));
            }
        }
        let instrument = match single.get("instrument") {
            Some(v) => Some(InstrumentId(v.parse().map_err(|_| {
                BadParam::new("instrument", "an instrument id, 0 to 4294967295")
            })?)),
            None => None,
        };
        let bad_underlying = || BadParam::new("underlying", "an asset code or an instrument id");
        let underlying = match single.get("underlying") {
            Some(v) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => Some(
                Underlying::Of(InstrumentId(v.parse().map_err(|_| bad_underlying())?)),
            ),
            Some(v) => Some(Underlying::Code(
                AssetCode::new(&v.to_ascii_uppercase()).map_err(|_| bad_underlying())?,
            )),
            None => None,
        };
        let kind = match single.get("kind") {
            Some(v) => Some(
                Kind::parse(v).ok_or(BadParam::new("kind", "spot, future, perpetual or option"))?,
            ),
            None => None,
        };
        let limit = match single.get("limit") {
            Some(v) => match v.parse::<usize>() {
                Ok(n) if (1..=MAX_LIMIT).contains(&n) => n,
                _ => return Err(BadParam::new("limit", "1 to 1000")),
            },
            None => DEFAULT_LIMIT,
        };
        let after = match single.get("cursor") {
            Some(v) => {
                Some(key_of(v).ok_or(BadParam::new("cursor", "the next of a previous answer"))?)
            }
            None => None,
        };
        let greeks = match single.get("includeGreeks") {
            Some(v) => flag(v).ok_or(INCLUDE_GREEKS)?,
            None => false,
        };
        Ok(Self {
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
        wanted: Option<&BTreeSet<Key>>,
    ) -> bool {
        if self.instrument.is_some_and(|i| i != e.instrument) {
            return false;
        }
        if wanted.is_some_and(|w| !w.contains(&key(e))) {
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
///
/// Under the M2 rules (`margined`) `im` and `mm` are on every row: the
/// listed margin, or `"0"` for a position that carries none (spot, a long
/// option), which the view does not list. A short option or a linear
/// position the view does not list could not be priced and stays without
/// them, as every row under the scenario rule.
///
/// Margin is the net position's (ADR 0028): of a hedged account's two legs
/// the one on the side of `net` has it whole and the other `"0"`, both
/// `"0"` for a matched pair, so the rows never count it twice.
fn row(
    e: &PositionEconomics,
    spec: Option<&ValidatedSpec>,
    margined: bool,
    margins: &BTreeMap<InstrumentId, (i128, i128)>,
    net: i64,
    greeks: Option<&OptionGreeks>,
) -> PositionView {
    let mut v = crate::account::position_view(e);
    let none = || {
        spec.is_some_and(|s| match s.spec().kind {
            InstrumentKind::Spot => true,
            InstrumentKind::Option { .. } => e.position.q > 0,
            InstrumentKind::Future | InstrumentKind::Perpetual => false,
        })
    };
    let carries = match e.leg {
        None => true,
        Some(PositionSide::Long) => net > 0,
        Some(PositionSide::Short) => net < 0,
    };
    let margin = match margins.get(&e.instrument) {
        Some(m) if carries => Some(*m),
        Some(_) => Some((0, 0)),
        None => (margined && (!carries || none())).then_some((0, 0)),
    };
    if let Some((im, mm)) = margin {
        v.im = Some(Signed(im));
        v.mm = Some(Signed(mm));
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
    let wanted: Option<BTreeSet<Key>> = sel
        .ids
        .as_ref()
        .map(|ids| ids.iter().filter_map(|id| key_of(id)).collect());
    let missing = sel.ids.as_ref().map_or_else(Vec::new, |ids| {
        ids.iter()
            .filter(|id| key_of(id).is_none_or(|k| rows.iter().all(|r| key(r) != k)))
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
    let greeks: BTreeMap<Key, OptionGreeks> = if sel.greeks {
        selected
            .iter()
            .filter_map(|(e, spec)| Some((key(e), greeks_of(e, spec)?)))
            .collect()
    } else {
        BTreeMap::new()
    };
    let mut page = selected
        .iter()
        .filter(|(e, _)| sel.after.is_none_or(|a| key(e) > a))
        .peekable();
    let mut positions = Vec::new();
    while positions.len() < sel.limit {
        let Some((e, spec)) = page.next() else {
            break;
        };
        positions.push(row(
            e,
            Some(spec),
            state.margined,
            &margins,
            net(rows, e.instrument),
            greeks.get(&key(e)),
        ));
    }
    let next = page
        .peek()
        .and(positions.last())
        .map(|last| last.position_id.clone());
    // The portfolio's totals: every selected option's Greeks and every
    // selected linear position's delta, all pages.
    let totals = sel.greeks.then(|| {
        totals(selected.iter().filter_map(|(e, spec)| {
            let g = match greeks.get(&key(e)) {
                Some(g) => g.position,
                None => linear_greeks(e, spec)?,
            };
            Some((e.underlying, g))
        }))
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
    let wanted = key_of(id)?;
    let instrument = wanted.0;
    let h = state.view.as_ref()?;
    let e = h.positions.iter().find(|e| key(e) == wanted)?;
    let margins = h
        .margins
        .iter()
        .filter(|(i, ..)| *i == instrument)
        .map(|(i, im, mm)| (*i, (*im, *mm)))
        .collect();
    let spec = state.specs.get(&instrument);
    let g = greeks.then(|| greeks_of(e, spec?)).flatten();
    Some(PositionAnswer {
        seq: Digits(h.seq),
        t: Digits(h.t.0),
        position: row(
            e,
            spec,
            state.margined,
            &margins,
            net(&h.positions, instrument),
            g.as_ref(),
        ),
    })
}

/// The `includeGreeks` of `GET /api/v1/positions/{positionId}`, or the
/// parameter that is not valid: an id that is not a position id's shape
/// is a 400, not a 404 (QA 35).
fn one_query(id: &str, pairs: &[(String, String)]) -> Result<bool, BadParam> {
    if key_of(id).is_none() {
        return Err(BadParam::new(
            "positionId",
            "a position id, the positionId of a row",
        ));
    }
    let mut greeks = None;
    for (k, v) in pairs {
        if k == "includeGreeks" {
            if greeks.is_some() {
                return Err(BadParam::new("includeGreeks", "given more than once"));
            }
            greeks = Some(flag(v).ok_or(INCLUDE_GREEKS)?);
        }
    }
    Ok(greeks.unwrap_or(false))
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
        // No view of this run yet (its first seconds): the positions are not
        // known, and an empty list would read as a flat account (QA P6).
        Some(Some(state)) if state.view.is_none() => Err(Box::new(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "IngressFull:hub",
        ))),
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
    description = "The token's account's open positions at its last released collateral view, in instrument order, a page at a time: each with its lots, the ledger's `basis`, `realised`, `fees` and `funding`, its average entry price, its unrealised PnL at the instrument's last mark and its margin under the M2 rule. Units: `lots` in lots of the instrument; `basis`, `upnl`, `realised`, `fees`, `funding`, `im` and `mm` in cash quanta (`10^-cashDecimals` USDC, `GET /api/v1/run`; micro USDC by default); `entryPrice` and `mark` decimal USDC per unit of the underlying (not ticks); Greeks decimal, in the units of `Greeks`. `seq` and `t` are the view's (the `seq` of `collateral` in `GET /api/v1/account` and of the WebSocket `collateral` message): an unchanged `seq` means nothing changed. The view is computed with the marks, about once per simulated second: it includes a fill once its `seq` is greater than the `fill` report's, so a read right after an order fills may not show it yet. Filters combine (all must hold): `instrument`, `underlying`, `kind` (any case), and a list of ids (`positionId`, repeated, or `ids`, comma separated; at most 200 in all), of which those with no open position are listed in `missing` (the request does not fail for them). The next page is `cursor` set to the answer's `next`, with the same filters. With `includeGreeks=true` each option position carries its Black-76 Greeks (per unit and per position) and the answer `greeks`, the portfolio's totals per underlying over every position the filters select, all pages: the options' Greeks plus each spot, future and perpetual position's delta, `lots * lot * contractSize` units of the underlying (so `kind=option` gives the options' totals alone); Greeks are priced only then. A `positionId` is opaque and stable for the run: the instrument id, or `<instrument>:long` and `<instrument>:short` for the legs of a derivative while the account is in hedge mode (`PUT /api/v1/account/position-mode`): then each open leg is a row, the long one first, with its `positionSide` and its own lots, basis, entry price, PnL, fees, funding and Greeks. Margin is the net position's: `im` and `mm` are on the leg on the side of the net and `\"0\"` on the other (`\"0\"` on both when they are equal), so the rows add up to the account's; both legs share the net position's liquidation price. Unknown query parameters are ignored. There is no account parameter.",
    params(PositionsQuery),
    responses(
        (status = 200, description = "One page of positions.", body = PositionsAnswer),
        (status = 400, description = "A parameter that is not valid (an unknown `kind`, a `limit` out of range, a `cursor` not from an answer, an `includeGreeks` that is not `true` or `false`, a repeated single parameter, more than 200 ids): `Unsupported`, with `param` the parameter and `detail` what it takes.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "limit", "detail": "1 to 1000"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account, or the account has no collateral views: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 503, description = "The account's first view of the run is not out yet (the first seconds of a run or of a new account), or the server could not ask the venue in time: `IngressFull:hub`, retry with backoff; or the run is over: `RunEnded:sealing`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "IngressFull:hub"})),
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
    match Selection::parse(&q) {
        Ok(sel) => axum::Json(select(&state, &sel)).into_response(),
        Err(bad) => bad.response(),
    }
}

/// `GET /api/v1/positions/{positionId}`.
#[utoipa::path(
    get,
    path = "/api/v1/positions/{positionId}",
    tag = "Account",
    operation_id = "getPosition",
    summary = "One open position",
    description = "One open position of the token's account at its last released collateral view (`seq`, `t`), as a row of `GET /api/v1/positions`, in the same units. With `includeGreeks=true` an option carries its Greeks. An id that is not a position id's shape is 400 `Unsupported` naming `positionId`; a well formed id with no open position (a flat position) is 404 `UnknownPosition`. Unknown query parameters are ignored.",
    params(("positionId" = String, Path, description = "The position's id, as `positionId` in a row."), PositionQuery),
    responses(
        (status = 200, description = "The position.", body = PositionAnswer),
        (status = 400, description = "The `positionId` is not a position id's shape (`abc`), or `includeGreeks` is not `true` or `false` or is given twice: `Unsupported`, with `param` and `detail`.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "positionId", "detail": "a position id, the positionId of a row"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account, or the account has no collateral views: `NotExternal`; or the key lacks the `trade` scope: `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "No open position of the account has this well formed id: `UnknownPosition`.", body = ErrorBody, example = json!({"reason": "UnknownPosition"})),
        (status = 503, description = "The account's first view of the run is not out yet (the first seconds of a run or of a new account), or the server could not ask the venue in time: `IngressFull:hub`, retry with backoff; or the run is over: `RunEnded:sealing`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "IngressFull:hub"})),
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
    let greeks = match one_query(&id, &q) {
        Ok(g) => g,
        Err(bad) => return bad.response(),
    };
    match one(&state, &id, greeks) {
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
                None,
                pos(2, 200_000_000),
                &specs[&InstrumentId(0)],
                Some(d("101")),
                None,
            ),
            economics_of(
                InstrumentId(1),
                None,
                pos(-3, -30_000_000),
                &specs[&InstrumentId(1)],
                Some(d("99")),
                None,
            ),
            economics_of(
                InstrumentId(2),
                None,
                pos(10, 15_000_000),
                &specs[&InstrumentId(2)],
                Some(c100),
                Some(f),
            ),
            economics_of(
                InstrumentId(3),
                None,
                pos(-10, -10_000_000),
                &specs[&InstrumentId(3)],
                Some(c110),
                Some(f),
            ),
            economics_of(
                InstrumentId(4),
                None,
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
                closed: xynthex_gateway::feeds::ClosedTotals::default(),
            })),
            specs: Arc::new(specs),
            margined: true,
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

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn q(p: &[(&str, &str)]) -> Option<Selection> {
        Selection::parse(&pairs(p)).ok()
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
        // Under M2 a position with no margin shows "0" (QA 35): spot and a
        // long option. A short option the view does not list could not be
        // priced: no margin fields.
        for i in [0, 2] {
            let p = &all.positions[i];
            assert_eq!((p.im, p.mm), (Some(Signed(0)), Some(Signed(0))), "{i}");
        }
        assert_eq!((all.positions[3].im, all.positions[3].mm), (None, None));
        let json = serde_json::to_value(&all.positions[0]).unwrap();
        assert_eq!(
            (json["im"].as_str(), json["mm"].as_str()),
            (Some("0"), Some("0"))
        );
        // Under the scenario rule no row has them.
        let pm = PositionsState {
            margined: false,
            ..state()
        };
        let rows = select(&pm, &q(&[]).unwrap()).positions;
        assert_eq!(rows[1].im, Some(Signed(300)), "a listed margin stays");
        assert!(rows[0].im.is_none() && rows[2].im.is_none());
        let xyz = select(&s, &q(&[("underlying", "xyz")]).unwrap());
        assert_eq!(ids(&xyz), ["0", "1", "2", "3"]);
        let by_id = select(&s, &q(&[("underlying", "4")]).unwrap());
        assert_eq!(ids(&by_id), ["4"]);
        let opts = select(
            &s,
            &q(&[("kind", "option"), ("underlying", "XYZ")]).unwrap(),
        );
        assert_eq!(ids(&opts), ["2", "3"]);
        // `kind` in any case: `/instruments` writes `Option`.
        for k in ["Option", "OPTION"] {
            assert_eq!(ids(&select(&s, &q(&[("kind", k)]).unwrap())), ["2", "3"]);
        }
        let one = select(&s, &q(&[("instrument", "1")]).unwrap());
        assert_eq!(ids(&one), ["1"]);
        // Unknown parameters are ignored.
        assert_eq!(ids(&select(&s, &q(&[("foo", "bar")]).unwrap())), ids(&all));
        // A parameter that is not valid is named, with what it takes.
        for (bad, param, detail) in [
            (
                vec![("kind", "swap")],
                "kind",
                "spot, future, perpetual or option",
            ),
            (vec![("limit", "0")], "limit", "1 to 1000"),
            (vec![("limit", "1001")], "limit", "1 to 1000"),
            (vec![("limit", "x")], "limit", "1 to 1000"),
            (
                vec![("cursor", "x")],
                "cursor",
                "the next of a previous answer",
            ),
            (
                vec![("includeGreeks", "yes")],
                "includeGreeks",
                "true or false",
            ),
            (
                vec![("includeGreeks", "True")],
                "includeGreeks",
                "true or false",
            ),
            (
                vec![("instrument", "x")],
                "instrument",
                "an instrument id, 0 to 4294967295",
            ),
            (
                vec![("underlying", "")],
                "underlying",
                "an asset code or an instrument id",
            ),
            (
                vec![("instrument", "1"), ("instrument", "2")],
                "instrument",
                "given more than once",
            ),
        ] {
            assert_eq!(
                Selection::parse(&pairs(&bad)),
                Err(BadParam::new(param, detail)),
                "{bad:?}"
            );
        }
    }

    /// `GET /api/v1/positions/{positionId}`: an id that is not a position
    /// id's shape is a 400 naming `positionId`; a well formed one with no
    /// position is the handler's 404.
    #[test]
    fn a_position_id_that_is_not_one_is_a_bad_parameter() {
        assert_eq!(one_query("9", &[]), Ok(false));
        assert_eq!(
            one_query("9", &pairs(&[("includeGreeks", "true")])),
            Ok(true)
        );
        assert_eq!(one_query("9:long", &[]), Ok(false));
        for id in [
            "abc",
            "",
            "-1",
            "9:",
            ":long",
            "9:both",
            "9:long:",
            "99999999999",
        ] {
            assert_eq!(
                one_query(id, &[]).map_err(|b| b.param),
                Err("positionId"),
                "{id}"
            );
        }
        assert_eq!(
            one_query("9", &pairs(&[("includeGreeks", "1")])),
            Err(BadParam::new("includeGreeks", "true or false"))
        );
        assert_eq!(
            one_query(
                "9",
                &pairs(&[("includeGreeks", "true"), ("includeGreeks", "true")])
            )
            .map_err(|b| b.detail),
            Err("given more than once")
        );
        assert!(one(&state(), "77", false).is_none());
    }

    /// ADR 0028: a hedged account's derivative has a row per open leg, by
    /// its own id; the net position's margin is on the leg on its side.
    #[test]
    fn a_leg_is_a_row_and_the_margin_is_on_the_side_of_the_net() {
        let hedged = |long: i64, short: i64, margins| {
            let mut s = state();
            let spec = s.specs[&InstrumentId(1)].clone();
            let view = Arc::get_mut(s.view.as_mut().unwrap()).unwrap();
            view.positions.remove(1);
            for (at, leg, q) in [
                (1, PositionSide::Long, long),
                (2, PositionSide::Short, short),
            ] {
                let pos = Position {
                    q,
                    basis: i128::from(q) * 10_000_000,
                    ..Position::default()
                };
                let row = economics_of(InstrumentId(1), Some(leg), pos, &spec, Some(d("99")), None);
                view.positions.insert(at, row);
            }
            view.margins = margins;
            s
        };
        let margin = |a: &PositionsAnswer| -> Vec<Option<(i128, i128)>> {
            a.positions
                .iter()
                .filter(|p| p.instrument == 1)
                .map(|p| Some((p.im?.0, p.mm?.0)))
                .collect()
        };
        let m = |im, mm| vec![(InstrumentId(1), im, mm)];
        let all = q(&[]).unwrap();
        let s = hedged(2, -5, m(300, 150));
        let a = select(&s, &all);
        assert_eq!(ids(&a), ["0", "1:long", "1:short", "2", "3", "4"]);
        assert_eq!(a.positions[2].position_side.as_deref(), Some("short"));
        assert_eq!(margin(&a), [Some((0, 0)), Some((300, 150))]);
        assert_eq!(
            margin(&select(&hedged(5, -2, m(300, 150)), &all)),
            [Some((300, 150)), Some((0, 0))]
        );
        // A matched pair has no margin; a net the view could not price
        // has none to show.
        assert_eq!(
            margin(&select(&hedged(5, -5, Vec::new()), &all)),
            [Some((0, 0)), Some((0, 0))]
        );
        assert_eq!(
            margin(&select(&hedged(5, -2, Vec::new()), &all)),
            [None, Some((0, 0))]
        );

        // Pages split between the legs; ids name one or the other.
        let page = select(&s, &q(&[("limit", "2")]).unwrap());
        assert_eq!(page.next.as_deref(), Some("1:long"));
        let page = select(&s, &q(&[("limit", "2"), ("cursor", "1:long")]).unwrap());
        assert_eq!(ids(&page), ["1:short", "2"]);
        let page = select(&s, &q(&[("ids", "1:short,1,2:long")]).unwrap());
        assert_eq!(ids(&page), ["1:short"]);
        assert_eq!(page.missing, ["1", "2:long"]);
        assert_eq!(
            ids(&select(&s, &q(&[("instrument", "1")]).unwrap())).len(),
            2
        );
        assert!(one(&s, "1", false).is_none());
        let row = one(&s, "1:short", false).unwrap().position;
        assert_eq!((row.lots.0, row.im), (-5, Some(Signed(300))));

        // The totals take each leg's delta: -3 lots net of 0.1.
        let g = select(
            &s,
            &q(&[("instrument", "1"), ("includeGreeks", "true")]).unwrap(),
        );
        let total = &g.greeks.unwrap()[0];
        assert_eq!(total.delta, Published::from(d("-0.3")));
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
        assert_eq!(
            Selection::parse(&pairs(&[("ids", many.join(",").as_str())])).map_err(|b| b.param),
            Err("ids")
        );
        let by_param: Vec<(&str, &str)> = many.iter().map(|i| ("positionId", i.as_str())).collect();
        assert_eq!(
            Selection::parse(&pairs(&by_param)).map_err(|b| b.param),
            Err("positionId")
        );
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

    /// Greeks only when asked for; the totals are the portfolio's (the
    /// options' Greeks and the linear positions' delta, QA 35 N4) over
    /// every selected position, not only the page.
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
        assert_eq!(
            full.greeks.as_ref(),
            Some(&totals),
            "every page the same totals"
        );
        let by: Vec<&str> = totals.iter().map(|u| u.underlying.as_str()).collect();
        assert_eq!(by, ["ABC", "XYZ"]);
        // ABC: a perpetual long 1 lot of 0.1, delta 0.1, nothing else.
        assert_eq!(
            (
                totals[0].delta.as_str(),
                totals[0].gamma.as_str(),
                totals[0].vega.as_str()
            ),
            ("0.1", "0", "0")
        );
        // XYZ: spot 2 units, perpetual short 0.3 units, and the calls.
        let options = d(g2.position.delta.as_str()) + d(g3.position.delta.as_str());
        assert_eq!(d(totals[1].delta.as_str()), d("2") - d("0.3") + options);
        let gamma = d(g2.position.gamma.as_str()) + d(g3.position.gamma.as_str());
        assert_eq!(d(totals[1].gamma.as_str()), gamma);
        // The filters select what the totals cover: options only, or one
        // underlying.
        let opts = select(
            &s,
            &q(&[("includeGreeks", "true"), ("kind", "option")]).unwrap(),
        );
        let t = opts.greeks.unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!(d(t[0].delta.as_str()), options);
        let abc = select(
            &s,
            &q(&[("includeGreeks", "true"), ("underlying", "ABC")]).unwrap(),
        );
        assert_eq!(abc.greeks.unwrap(), [totals[0].clone()]);
        // One lot of 0.1 times 10: a position of one unit.
        assert_eq!(g2.position.delta, g2.unit.delta);
        let single = one(&s, "2", true).unwrap();
        assert_eq!(single.position.greeks, Some(g2));
        assert!(one(&s, "2", false).unwrap().position.greeks.is_none());
        assert!(one(&s, "77", false).is_none());
        assert!(one(&s, "x", false).is_none());
    }

    #[test]
    fn no_view_yet_has_no_position() {
        let s = PositionsState {
            view: None,
            specs: Arc::new(BTreeMap::new()),
            margined: true,
        };
        let a = select(&s, &q(&[("ids", "1")]).unwrap());
        assert_eq!((a.seq, a.positions.len()), (Digits(0), 0));
        assert_eq!(a.missing, ["1"]);
        assert!(one(&s, "1", false).is_none());
    }
}
