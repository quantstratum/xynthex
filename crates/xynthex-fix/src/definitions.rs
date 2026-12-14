//! Instrument definitions and status (`docs/design/gateway.md` 12.5,
//! XM4-12): a `SecurityList (y)` of instruments from the released view of
//! the account's feed (I19), and `SecurityStatus (f)` for a status change.
//! Pure functions of the spec and the status, as the rest of the edge's
//! rendering.

use xynthex_core::router::InstrumentStatus;
use xynthex_types::{InstrumentKind, InstrumentSpec, OptionRight};

use crate::dictionary::{LOT_SIZE, MAX_TRADE_VOL, MIN_PRICE_INCREMENT};
use crate::outbound::{Report, civil};

/// What a client asked for in an `x` (12.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRequest {
    /// `SecurityReqID (320)`.
    pub req_id: String,
    /// `SubscriptionRequestType (263) = 1`: updates after the snapshot.
    pub updates: bool,
}

/// An `x` read: a request the edge answers, or the reason it refuses it.
///
/// # Errors
///
/// The `Text` of the refusing `y`: `SecurityListRequestType` other than 4
/// (every instrument), or `SubscriptionRequestType` other than 0 or 1.
pub fn list_request(
    req_id: Option<&str>,
    list_type: Option<&str>,
    subscription: Option<&str>,
) -> Result<ListRequest, (String, &'static str)> {
    let req_id = req_id.unwrap_or_default().to_owned();
    if list_type != Some("4") {
        return Err((req_id, "Unsupported"));
    }
    let updates = match subscription.unwrap_or("0") {
        "0" => false,
        "1" => true,
        _ => return Err((req_id, "Unsupported")),
    };
    Ok(ListRequest { req_id, updates })
}

/// The `Instrument` fields and the rest of one `NoRelatedSym` entry of a
/// `y`, in dictionary order (12.5).
#[must_use]
pub fn related_sym(spec: &InstrumentSpec, status: InstrumentStatus) -> Vec<(u32, String)> {
    let (security_type, sub_type) = match spec.kind {
        InstrumentKind::Spot => ("FOR", "SPOT"),
        InstrumentKind::Future => ("FUT", "DATED"),
        InstrumentKind::Perpetual => ("FUT", "PERP"),
        InstrumentKind::Option { .. } => ("OPT", "EURO"),
    };
    let mut f = vec![
        (55, spec.symbol.clone()),
        (48, spec.id.0.to_string()),
        (22, "8".into()),
        (167, security_type.into()),
        (762, sub_type.into()),
    ];
    if let Some(dated) = &spec.dated {
        // The expiry's calendar date (its symbol date, ECON 3.7).
        let (y, m, d, ..) = civil(dated.date_key.unwrap_or(dated.expiry));
        f.push((200, format!("{y:04}{m:02}")));
        f.push((541, format!("{y:04}{m:02}{d:02}")));
    }
    if let InstrumentKind::Option { strike, right } = spec.kind {
        f.push((202, strike.to_string()));
        f.push((
            201,
            match right {
                OptionRight::Call => "1",
                OptionRight::Put => "0",
            }
            .into(),
        ));
    }
    let multiplier = match spec.kind {
        InstrumentKind::Spot => "1".to_owned(),
        _ => spec.contract_size.normalize().to_string(),
    };
    f.push((231, multiplier));
    if spec.kind != InstrumentKind::Spot {
        // The index (ECON 4) as the underlying.
        f.push((711, "1".into()));
        f.push((311, spec.underlying.to_string()));
    }
    f.push((15, spec.quote.to_string()));
    // Quantities are counted in lots.
    f.push((561, "1".into()));
    f.push((562, spec.min_qty.0.to_string()));
    f.push((MIN_PRICE_INCREMENT, spec.tick.normalize().to_string()));
    f.push((LOT_SIZE, spec.lot.normalize().to_string()));
    f.push((MAX_TRADE_VOL, spec.max_qty.0.to_string()));
    // Its status now, so a snapshot shows an expired or
    // halted instrument as such.
    f.push((326, trading_status(status).into()));
    f
}

/// A `y` listing `specs` with their statuses for request `req_id`;
/// `response_id` numbers the answers of the session
/// (`SecurityResponseID (322)`).
#[must_use]
pub fn security_list<'a>(
    req_id: &str,
    response_id: u64,
    specs: impl IntoIterator<Item = (&'a InstrumentSpec, InstrumentStatus)>,
) -> Report {
    let entries: Vec<Vec<(u32, String)>> = specs
        .into_iter()
        .map(|(s, status)| related_sym(s, status))
        .collect();
    let mut fields = vec![
        (320, req_id.to_owned()),
        (322, response_id.to_string()),
        (560, "0".into()),
        (393, entries.len().to_string()),
        (893, "Y".into()),
        (146, entries.len().to_string()),
    ];
    for e in entries {
        fields.extend(e);
    }
    Report {
        msg_type: "y",
        fields,
    }
}

/// The `y` refusing an `x` (`SecurityRequestResult (560) = 1`, invalid or
/// unsupported request), with the S1 name as `Text`.
#[must_use]
pub fn security_list_refused(req_id: &str, response_id: u64, text: &str) -> Report {
    Report {
        msg_type: "y",
        fields: vec![
            (320, req_id.to_owned()),
            (322, response_id.to_string()),
            (560, "1".into()),
            (58, text.to_owned()),
        ],
    }
}

/// `SecurityTradingStatus (326)` for a status (12.5): `17` active, `2`
/// halted (the expiry halt and settlement, 2.6), `18` expired.
#[must_use]
pub const fn trading_status(status: InstrumentStatus) -> &'static str {
    match status {
        InstrumentStatus::Active => "17",
        InstrumentStatus::Halted | InstrumentStatus::Settling => "2",
        InstrumentStatus::Expired => "18",
    }
}

/// An `f` for a status change of `spec`, for the subscription `req_id`.
#[must_use]
pub fn security_status(req_id: &str, spec: &InstrumentSpec, status: InstrumentStatus) -> Report {
    Report {
        msg_type: "f",
        fields: vec![
            (324, req_id.to_owned()),
            (55, spec.symbol.clone()),
            (48, spec.id.0.to_string()),
            (22, "8".into()),
            (326, trading_status(status).into()),
        ],
    }
}
