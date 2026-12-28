//! The JSON wire of the WS and REST market data protocol
//! (`docs/design/gateway.md` 13.3, 13.4, 13.8.1, 13.8.2).
//!
//! **The wire unit contract (13.3).** Every tick, lot, `u64` id, counter and
//! simulated time is a string of decimal digits ([`Digits`], [`Digits128`]);
//! a published `Decimal` is its canonical string ([`Published`]); a `u32`
//! id is a JSON number. No binary float: nothing here parses or prints one.
//!
//! **One source for both sides (ADR 0015 decision 6).** These types decode
//! and encode the golden vectors in `frontend/test/vectors/ws-market.json`
//! to the same values as the TypeScript client (`tests/vectors.rs`).

use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The protocol version (13.8.1).
pub const PROTOCOL_VERSION: u32 = 1;

/// A `u64` as a string of decimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Digits(pub u64);

/// A `u128` (ticks) as a string of decimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Digits128(pub u128);

/// A published decimal, as published: `-?[0-9]+(\.[0-9]+)?`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Published(String);

impl Published {
    /// The text of a published value; refuses anything but a plain decimal.
    ///
    /// # Errors
    ///
    /// When `text` is not `-?[0-9]+(\.[0-9]+)?`.
    pub fn new(text: impl Into<String>) -> Result<Self, String> {
        let text = text.into();
        if is_decimal(&text) {
            Ok(Self(text))
        } else {
            Err(format!("not a decimal: {text}"))
        }
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<xynthex_types::Decimal> for Published {
    fn from(d: xynthex_types::Decimal) -> Self {
        // `Decimal`'s `Display` keeps its scale: the value as published.
        Self(d.to_string())
    }
}

fn is_decimal(s: &str) -> bool {
    let body = s.strip_prefix('-').unwrap_or(s);
    let (whole, frac) = body
        .split_once('.')
        .map_or((body, None), |(w, f)| (w, Some(f)));
    let digits = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
    digits(whole) && frac.is_none_or(digits)
}

fn digits_only(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

struct DigitsVisitor<const WIDE: bool>;

impl<'de, const WIDE: bool> Visitor<'de> for DigitsVisitor<WIDE> {
    type Value = u128;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string of decimal digits")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<u128, E> {
        if !digits_only(v) {
            return Err(E::custom(format!("not a digit string: {v}")));
        }
        let n: u128 = v
            .parse()
            .map_err(|_| E::custom(format!("out of range: {v}")))?;
        if !WIDE && n > u128::from(u64::MAX) {
            return Err(E::custom(format!("above u64: {v}")));
        }
        Ok(n)
    }
}

impl Serialize for Digits {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Digits {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let n = d.deserialize_str(DigitsVisitor::<false>)?;
        u64::try_from(n).map(Self).map_err(de::Error::custom)
    }
}

impl Serialize for Digits128 {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Digits128 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_str(DigitsVisitor::<true>).map(Self)
    }
}

impl Serialize for Published {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Published {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::new(s).map_err(de::Error::custom)
    }
}

/// One book level: `side` is `"bid"` or `"ask"`; an unknown name is kept
/// (13.8.1) so a decoder of this type does not fail on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(description = "One book level, aggregated by price.")]
pub struct Level {
    /// `bid` or `ask`.
    #[schema(value_type = crate::openapi::BookSide)]
    pub side: String,
    /// Ticks.
    pub price: Digits128,
    /// Lots, the resulting quantity (0 removes the level).
    pub qty: Digits,
    /// The level's orders, first to trade first; their quantities sum to
    /// `qty`. Only when asked for (ADR 0032): `"orders": true` in the
    /// `subscribe`, `orders=true` over REST. In a `bookDelta` it is the whole
    /// queue of the level now, empty for a level that emptied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orders: Option<Vec<LevelOrder>>,
}

/// One order of a book level (ADR 0032).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schema(description = "One order of a book level, in its place in the queue.")]
pub struct LevelOrder {
    /// The order's id, the one its owner's reports carry.
    pub order_id: Digits,
    /// The lots it shows.
    pub qty: Digits,
}

/// The index in a reference snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IndexPoint {
    /// The input's time.
    pub event_t: Digits,
    /// The published value.
    pub value: Published,
    /// The index is stale.
    pub stale: bool,
}

/// A forward in a reference snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForwardPoint {
    /// The option expiry.
    pub expiry: Digits,
    /// The input's time.
    pub event_t: Digits,
    /// The published forward.
    pub value: Published,
}

/// The edge's predicted funding of a perpetual (13.8.2), carried by its
/// `mark` on WS only: the rate the next funding event would publish if the
/// premium of the view at this release held to it (ECON 15.2), and the
/// instant of that event. An estimate, never a record: the record is the
/// `fundingRate` of the funding event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PredictedFunding {
    /// The predicted rate, 10 decimals as a funding record's.
    pub rate: Published,
    /// The premium sample of the view (ECON 15.1), 10 decimals.
    pub premium: Published,
    /// The interest component `i`.
    pub interest: Published,
    /// The next funding instant (simulated).
    pub next_funding_t: Digits,
}

/// An option's Greeks at a mark (ADR 0024 section 7), carried by its
/// `mark` when the subscription asked for them and by `GET
/// /api/v1/marks?includeGreeks=true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(
    description = "An option's Greeks per unit of the underlying at its mark: the undiscounted Black-76 at the forward published with the mark, the option's strike, the time from the mark to its expiry (years of 365 days) and the volatility that prices the mark, rounded half to even to 12 places. With no such volatility they are the intrinsic limit and `iv` is absent. The `unit` of a position's Greeks (`PositionGreeks`)."
)]
pub struct MarkGreeks {
    /// The forward used: the `OptionForward` of the expiry at the mark.
    pub forward: Published,
    /// The implied volatility, a fraction (0.8 is 80 percent); absent for
    /// the intrinsic limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub iv: Option<Published>,
    /// `dV/dF`, units of the underlying.
    pub delta: Published,
    /// `d2V/dF2`, units of the underlying per USDC of the forward.
    pub gamma: Published,
    /// USDC per volatility point (0.01).
    pub vega: Published,
    /// USDC per day (1/365 year).
    pub theta: Published,
}

/// A fixing in a reference snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FixingPoint {
    /// The expiry.
    pub expiry: Digits,
    /// The sample number.
    pub k: Digits,
    /// The published value.
    pub value: Published,
}

/// A server frame (13.4, 13.8.1, 13.8.2). Enumerated fields are names as
/// strings; [`names`] lists the known ones.
///
/// A client ignores a field it does not know (XM8-BE1), so a server may add
/// an optional field to a frame within protocol 1. The golden vector test
/// keeps the decoding strict: every valid vector encodes back to its frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[allow(missing_docs, clippy::large_enum_variant)] // a wire record, built and written at once
pub enum Server {
    Welcome {
        protocol: u32,
        feed: u32,
        heartbeat_ms: u32,
        account: Option<u32>,
        run_id: String,
        cash_decimals: u32,
        xyz_quantum: Published,
        /// The run start instant (simulated), when the server knows it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_t: Option<Digits>,
        /// The planned end instant (simulated), when the server knows it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_t: Option<Digits>,
        /// The run's fee schedules and margin parameters (XM8-14).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        economics: Option<crate::economics::Economics>,
    },
    Error {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instrument: Option<u32>,
        /// The `reqId` of the frame refused, when it could be read (QA P5).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        req_id: Option<Digits>,
        /// Its `clOrdId`, when it could be read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cl_ord_id: Option<Digits>,
    },
    Subscribed {
        id: u32,
    },
    DefinitionsEnd {
        id: u32,
        def_seq: Digits,
    },
    InstrumentDefinition {
        feed_seq: Digits,
        release_t: Digits,
        def_seq: Digits,
        event_t: Digits,
        instrument: u32,
        symbol: String,
        kind: String,
        underlying: String,
        quote: String,
        settlement: String,
        contract_size: Published,
        tick: Published,
        lot: Published,
        min_qty: Digits,
        max_qty: Digits,
        fee_schedule: u32,
        expiry: Digits,
        listing_time: Digits,
        /// A future's or option's settlement window `W`, simulated
        /// nanoseconds: it settles in cash at the index TWAP of the fixings
        /// in `(expiry - W, expiry]` (ECON 7; XM8-16). Absent otherwise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        settlement_window: Option<Digits>,
        strike: Published,
        put_call: String,
        status: String,
    },
    InstrumentStatus {
        feed_seq: Digits,
        release_t: Digits,
        def_seq: Digits,
        event_t: Digits,
        instrument: u32,
        status: String,
    },
    BookSnapshot {
        feed_seq: Digits,
        release_t: Digits,
        instrument: u32,
        inst_seq: Digits,
        part: u32,
        last_part: bool,
        levels: Vec<Level>,
    },
    BookDelta {
        feed_seq: Digits,
        release_t: Digits,
        instrument: u32,
        inst_seq: Digits,
        levels: Vec<Level>,
    },
    Trade {
        feed_seq: Digits,
        release_t: Digits,
        instrument: u32,
        inst_seq: Digits,
        event_t: Digits,
        trade_id: Digits,
        price: Digits128,
        qty: Digits,
        taker_side: String,
    },
    Mark {
        feed_seq: Digits,
        release_t: Digits,
        instrument: u32,
        inst_seq: Digits,
        event_t: Digits,
        value: Published,
        /// Open interest in lots at this release (XM8-14); absent for spot.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        open_interest: Option<Digits>,
        /// A perpetual's predicted funding (13.8.2), WS only; absent for
        /// every other kind, or before the view has an index.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        predicted_funding: Option<PredictedFunding>,
        /// An option's Greeks at this mark, only for a subscription with
        /// `greeks` (13.8.2).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        greeks: Option<MarkGreeks>,
    },
    FundingRate {
        feed_seq: Digits,
        release_t: Digits,
        instrument: u32,
        inst_seq: Digits,
        event_t: Digits,
        rate: Published,
        premium: Published,
        interest: Published,
        mark: Published,
    },
    IndexValue {
        feed_seq: Digits,
        release_t: Digits,
        ref_seq: Digits,
        event_t: Digits,
        value: Published,
        stale: bool,
    },
    OptionForward {
        feed_seq: Digits,
        release_t: Digits,
        ref_seq: Digits,
        event_t: Digits,
        expiry: Digits,
        value: Published,
    },
    Fixing {
        feed_seq: Digits,
        release_t: Digits,
        ref_seq: Digits,
        event_t: Digits,
        expiry: Digits,
        k: Digits,
        value: Published,
    },
    Settlement {
        feed_seq: Digits,
        release_t: Digits,
        ref_seq: Digits,
        event_t: Digits,
        expiry: Digits,
        price: Published,
    },
    RefSnapshot {
        feed_seq: Digits,
        release_t: Digits,
        ref_seq: Digits,
        index: Option<IndexPoint>,
        forwards: Vec<ForwardPoint>,
        fixings: Vec<FixingPoint>,
    },
    ReleaseEnd {
        feed_seq: Digits,
        release_t: Digits,
    },
    Heartbeat {
        feed_seq: Digits,
        release_t: Digits,
    },
    RunStatus {
        k: Published,
        lag_ns: Digits,
        late_count: Digits,
        sealed: bool,
        /// The run's phase, one of [`names::PHASES`] (XM8-BE1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phase: Option<String>,
        /// The simulated time the run has reached.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        t: Option<Digits>,
        /// The run start instant (simulated).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_t: Option<Digits>,
        /// The planned end instant (simulated).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_t: Option<Digits>,
        /// When the driver started taking inputs, Unix nanoseconds (wall).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_wall: Option<Digits>,
        /// When the run ended, or the running estimate of its end, Unix
        /// nanoseconds (wall).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_wall: Option<Digits>,
        /// The run before this one and its verification
        /// (`docs/design/seal-async.md` 3).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous: Option<PreviousRun>,
        /// The past runs whose verification failed, and those that could
        /// not be verified (any run, not only the previous one).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        verify_mismatch: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        verify_unverifiable: Option<u64>,
    },
    RunEnded {
        feed_seq: Digits,
    },
}

/// The run before this one, in `runStatus` and `/api/v1/status`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
// Lenient, as `Server`: a field added later must not fail a whole
// `runStatus` in an older client.
#[serde(rename_all = "camelCase")]
// Its own name in the OpenAPI document: `PreviousRun` there is the
// account's totals (`wire_orders`), and one name holds one schema (QA N46).
#[schema(as = PreviousRunStatus)]
pub struct PreviousRun {
    /// Its run id.
    pub run_id: String,
    /// `verifying`, `verified`, `mismatch` or `unverifiable`.
    #[schema(value_type = crate::openapi::Verification)]
    pub verification: String,
    /// Its output hash (hex), once verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub output_hash: Option<String>,
    /// Why it could not be verified, when `unverifiable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub reason: Option<String>,
}

/// The names each enumerated field may take; others are kept as unknown.
pub mod names {
    /// `side`, `takerSide`.
    pub const SIDES: [&str; 2] = ["bid", "ask"];
    /// `kind`.
    pub const KINDS: [&str; 4] = ["Spot", "Future", "Perpetual", "Option"];
    /// `putCall`.
    pub const PUT_CALL: [&str; 3] = ["None", "Call", "Put"];
    /// `status`.
    pub const STATUSES: [&str; 4] = ["Active", "Halted", "Settling", "Expired"];
    /// `runStatus.phase` (XM8-BE1), in the order a run goes through them.
    pub const PHASES: [&str; 4] = ["starting", "live", "sealing", "ended"];
}

impl Server {
    /// The frame's JSON text.
    ///
    /// # Panics
    ///
    /// Never: every field serializes.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a server frame serializes")
    }
}

/// A scope of a subscription (13.5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    /// The listed instruments.
    Instruments,
    /// Every instrument of the feed, later listings included.
    All,
    /// Index, forwards, fixings, settlements.
    Reference,
    /// Definitions and status only.
    Definitions,
}

/// A client frame (13.8.1, 13.8.2). Order entry (XM4-15) is not here: such
/// a frame is answered `Unsupported`. Its `Debug` never prints the token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[allow(missing_docs)]
pub enum Client {
    Hello {
        protocol: u32,
        token: String,
    },
    Subscribe {
        id: u32,
        scope: Scope,
        #[serde(default)]
        instruments: Vec<u32>,
        /// Scopes `instruments` and `all`: an option's `mark` carries its
        /// Greeks (13.8.2); false when absent and left out when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        greeks: bool,
        /// Scopes `instruments` and `all`: every book level carries its
        /// orders (ADR 0032); false when absent and left out when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        orders: bool,
    },
    Unsubscribe {
        id: u32,
        scope: Scope,
        #[serde(default)]
        instruments: Vec<u32>,
    },
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hello { protocol, .. } => f
                .debug_struct("Hello")
                .field("protocol", protocol)
                .field("token", &"<redacted>")
                .finish(),
            Self::Subscribe {
                id,
                scope,
                instruments,
                greeks,
                orders,
            } => f
                .debug_struct("Subscribe")
                .field("id", id)
                .field("scope", scope)
                .field("instruments", &instruments.len())
                .field("greeks", greeks)
                .field("orders", orders)
                .finish(),
            Self::Unsubscribe {
                id,
                scope,
                instruments,
            } => f
                .debug_struct("Unsubscribe")
                .field("id", id)
                .field("scope", scope)
                .field("instruments", &instruments.len())
                .finish(),
        }
    }
}
