# ADR 0024: account view, positions, position economics and option Greeks

Status: accepted (issue #38). Sections 1 to 7 are built for REST and WS
(to ship as 1.2.0); section 8, FIX and SBE, is the design of a second
branch.

## Context

- The WebSocket account view (`subscribe {scope: "account"}`,
  gateway.md 13.8.4) answers an `accountSnapshot` (open orders and
  triggers, positions in lots, the last released collateral view with
  per position margins, the last liquidation record, the last
  settlements) and then live updates. REST had none of it, so a REST
  only client could not see what it holds or how close it is to
  liquidation.
- The wire `Position` carries lots only. The ledger keeps, per account
  and instrument, `basis`, `realised`, `fees` and `funding` (ECON 10.3,
  `crates/xynthex-core/src/ledger/mod.rs` `Position`), but no output
  carries them, so no edge showed an entry price or an unrealised PnL.
- No protocol publishes option Greeks. Black-76 pricing
  (`crates/xynthex-kernels/src/b76.rs`) and the implied volatility
  solver (`iv.rs`) exist for the core's marks.
- The hub already follows, from the committed outputs and in commit
  order, the positions, index, marks and specs of the accounts with
  collateral views, to price their per position margins at each view
  (`Committed`, `crates/xynthex-gateway/src/feeds.rs`, XM8-16).
- Clients poll positions often, and an account can hold thousands.
- Replay determinism is fixed: nothing here may change a core input, a
  record, a tape or a fingerprint.

## Decision

### 1. Two REST resources: the account and its positions

`GET /api/v1/account` is the account's state at one `seq`, small enough
to poll: `{seq, t, positionCount, collateral, liquidation, settled}`.
Its `seq` is the snapshot's: the input of the account's last record in
its report store (an order or trigger report, a fill, an ADL close, a
liquidation record, a settlement), the WebSocket `accountSnapshot`'s
`seq`; it does not move with the marks. `collateral.seq` is the
collateral view's, which moves with the marks: the WebSocket
`collateral` message's `seq` and the `seq` of `/positions` (QA 35 N7:
two clocks, both as promised; the docs now say which is which).
`collateral` is the last released collateral view's totals (`seq`, `t`,
`cash`, `xyz`, `equity`, `collateral`, `im`, `mm`; `null` before the
first), `liquidation` the last liquidation record (`null` when none),
`settled` the last settlements at expiry, `positionCount` the number of
open positions. It lists no positions, orders or triggers: those have
their own routes (`/positions`, `/orders`, `/triggers`), and the equity
curve is `/equity`.

The hub answers a new `HubRequest::AccountView { account }` with the
same `AccountSnapshot` an account view connection gets
(`Hub::account_view`: the store's state at its latest record and the
last collateral view released to the account), without subscribing a
queue and without the equity curve. The WS connection and the route
convert it with one function, `AccountView::of_snapshot`
(`crates/xynthex-ws/src/account.rs`); the REST answer keeps the
snapshot's `seq`, `t`, `liquidation` and `settled`, its collateral
totals, and counts its positions (`AccountView::answer`).
`rest_and_ws_read_one_account_snapshot`
(`crates/xynthex-scenarios/tests/gateway_feeds.rs`) asks a real hub for
both at one step and compares them.

`GET /api/v1/positions` lists the open positions with their economics
and margins (section 2), from the account's last released collateral
view (`HubRequest::Positions`: the view and the specs, both shared;
filters, paging and Greeks are worked on the request's task, off the
hub thread):

- `seq` and `t` are the view's: an unchanged `seq` means nothing
  changed, so a poller compares one number;
- filters, all of which must hold: `instrument=<id>`,
  `underlying=<asset code or instrument id>` (an id stands for its
  underlying), `kind=spot|future|perpetual|option` in any case (`Option`,
  as `/instruments` writes it, is accepted), and a list of ids
  (`positionId=a&positionId=b`, or `ids=a,b`, or both; at most 200 after
  removing repeats, 400 `Unsupported` above). Ids with no open position
  are listed in `missing` and do not fail the request; an id that a
  filter leaves out is not missing;
- rows in instrument order, `limit` 1 to 1,000 (100 by default); `next`
  is an opaque cursor, passed back as `cursor` with the same filters;
  `null` on the last page. A cursor stays valid across views (keyset
  paging on the instrument): a position opened or closed between two
  pages is listed or not by its place, never twice;
- `includeGreeks=true` (exactly `true` or `false`) adds each option
  row's Greeks and the answer's `greeks`, the portfolio's totals per
  underlying over every selected position (all pages, so each page
  carries the same totals; section 3). Greeks are priced only then;
- a parameter that is not valid (an unknown `kind`, a `limit` out of
  range, a cursor not from an answer, an `includeGreeks` that is not
  `true` or `false`, a single parameter given twice, more than 200 ids)
  is 400 `{"reason": "Unsupported", "param": "<name>", "detail":
  "<what it takes>"}`: `reason` stays `Unsupported`, which clients match
  on, and the two optional fields (QA 35 N5, also on `/fills`) name the
  parameter and say why, for people; unknown parameters are ignored, as
  on the other routes.

`GET /api/v1/positions/{positionId}` is one row with its view's `seq`
and `t`, `includeGreeks` as above. An id that is not a position id's
shape (`abc`) is 400 `Unsupported` with `param` `positionId`; a well
formed id with no open position (a flat one) is 404 `UnknownPosition`,
a new S1 name (number 34, append only).

The three routes are in tag `Account`, need a bearer of a trading
account with the `trade` scope (401 `NotAuthorized`, 403
`MissingScope`, 403 `NotExternal` for an operator token, an account
with no store for `/account`, or with no collateral views for
`/positions`) and answer 503 as the other hub queries. Before the first
view `/positions` answers `seq` 0 and no rows.

### 2. Position economics on the collateral view, priced by the hub

Each collateral view (`HeldCollateral`) carries one row per open
position: `positionId`, `instrument`, `lots`, `basis`, `entryPrice`,
`mark`, `upnl`, `realised`, `fees`, `funding`. They go on the collateral
view, priced like `margins` at the marks committed with the view's
input, so a row has the view's `seq` and agrees with its `equity`, `im`
and `mm`; the `position` rows of the WS view stay lots only, driven by
the account's records. A REST row adds the position's `im` and `mm`
(the WS view lists them in `margins`). Under the M2 rules they are on
every REST row: a position with no margin (spot, a long option), which
`margins` does not list, shows `"0"` (QA 35; `PositionsState::margined`
tells the edge the rule splits the margin per position). Under the
scenario rule the account is margined as one portfolio and no row
carries them.

Units, unchanged and now written on every field of the OpenAPI schemas
(QA 35 N6): `lots` in lots; `basis`, `upnl`, `realised`, `fees`,
`funding`, `im`, `mm` and the account's cash amounts in cash quanta
(`10^-cashDecimals` USDC); `entryPrice` and `mark` decimal USDC per unit
of the underlying. A fill (`/fills`, the WS `fill`) keeps the order
entry units: `price` in ticks, `qty` in lots, `cumCash` and `fee` in
cash quanta.

The hub's `Committed` keeps the ledger's `Position` per tracked account
and instrument and follows it with the ledger's own functions, made
public for it: `apply_to_position` (a fill, then `realised` and the
leg's `fee` added as the ledger adds them), `apply_adl_to_position` (an
ADL close: the released basis and realised amount, extracted from
`stage_adl`, which now calls it) and the funding rounding of
`round_flow` on the `FundingRecord`'s per account flows; an expiry
removes the instrument. `upnl` is the ledger's `upnl` (the new free
function `upnl_of`, which `Ledger::upnl` calls). A flat position keeps
its counters, as the ledger's does, so a position reopened later shows
the instrument's cumulative `realised`, `fees` and `funding`.
`the_views_positions_are_the_ledgers` checks the hub's row against a
core `Ledger` after an open, a reduction, a flip, a funding flow and an
ADL close.

`entryPrice` is `basis * c_q / (lots * lot * contractSize)`, rounded
half to even to 12 places: a computed decimal, not a tick. All amounts
follow the wire unit contract (gateway.md 13.3): quanta and lots as
digit strings, prices as decimal strings, never a JSON number.

The core changes are refactors that keep the arithmetic: no input,
output, record, tape, checkpoint or hash changes, and the scenario,
lockstep and replay tests pass unchanged.

Instruments a venue is built with have no `Listed` output, so the hub
did not know their specs (`HeldViews::define` had no caller): their
margins and economics were left out. `Hub::with_specs` defines them; a
run whose instruments are all listed by the grid (`serve`) needs no
change.

### 3. Option Greeks, priced on request

The held view stores, for an option row, the instant and the forward of
its last mark (`MarkForward`); nothing prices Greeks until a REST
request asks with `includeGreeks=true` (`positions::greeks_of`), then:

- the **undiscounted Black-76** of `b76`: no rate, no discount and no
  averaging, on the forward `F` published with the option's last mark
  (its `MarkEvent.forward`, the `OptionForward` of its expiry at that
  mark event; a mark without one, and an expiry, drop it), the strike
  `K` and `tau`, the time from that mark to the expiry in years of 365
  days (the core's `tau`);
- **`iv`**, the volatility at which that price equals the mark, with the
  core solver (`iv::implied`, default tolerance and iteration cap, a cap
  of 10, that is 1000 percent), inverted on the out of the money side:
  an in the money call is inverted as its put `c - (F - K)`, an in the
  money put as its call `p + (F - K)`;
- **the Greeks** at `iv` (`b76::greeks`, `b76::greeks_decimal`): `delta`
  (`N(d1)`, `N(d1) - 1` for a put) in units of the underlying per unit,
  `gamma` per USDC of the forward, `vega` in USDC per volatility point
  (the raw `F phi(d1) sqrt(tau)` over 100) and `theta` in USDC per day
  (`-F phi(d1) sigma / (2 sqrt(tau))` over 365);
- **per position**: each per unit value times `lots * lot *
  contractSize`;
- **per underlying**, the portfolio's: the sum over the selected
  positions on it of each option's position Greeks and each spot,
  future and perpetual position's delta, its size `lots * lot *
  contractSize` in units of the underlying (delta 1 per unit, scaled as
  an option's), with gamma, vega and theta 0
  (`positions::linear_greeks`, `positions::totals`). The filters select
  what the totals cover, as the rows (`kind=option` gives the options'
  totals alone); the cursor does not. A linear row carries no `greeks`
  object (`greeks` is a Black-76 pricing with its forward and `iv`); its
  delta is its size. An option with no mark is in neither. The account's
  `xyz` balance is not a position and is not counted. First built with
  the options alone, which QA 35 (N4) found misleading: a perpetual long
  2, a future long 1, a call long 1 and a put short 1 gave a delta of
  0.1 instead of about 3.1.

Every value is rounded half to even to 12 places. When no volatility
prices the mark (a mark at or below the model's intrinsic value, which
the discount of the core's mark can give deep in the money, a mark above
the cap, or no time left) the Greeks are the intrinsic limit: `delta` 1
for a call above the strike, -1 for a put below it, 0 otherwise, the
rest 0, and `iv` absent.

The mark itself is the core's Asian and discounted value (ECON 6.5).
The model above is a European proxy of it, self consistent (its price at
`iv` is the mark) and documented, not the mark's own sensitivities: in
the fixing window the averaging reduces the true delta, which the
proxy does not show. `an_option_is_priced_with_b76_at_its_forward_and_mark`
pins one case: an at the money call 0.25 years out marked at its
Black-76 price at 0.8 recovers `iv` 0.8 and `b76`'s Greeks
(`golden_decimal_greeks` pins `b76` itself).

### 4. The WS account view: economics always, Greeks when asked

The WS view keeps its messages. Each `collateral` message, live and in
the snapshot, gains `positions`, the rows of section 2 (no `im` and
`mm`: they are in `margins`), absent when the account holds nothing.
They ride on the collateral messages because `upnl` moves with the
marks, which a `position` update (sent on a record) does not follow.

Greeks come only to a connection that asks: `subscribe {scope:
"account", greeks: true}`. Then each option row of
`collateral.positions` carries `greeks` as a REST row does, and the
collateral message, live and in the snapshot, `greeks`, the totals per
underlying of section 3 over every position. They are priced on the
connection's own task from the released view (`greeks::account`, the
function the REST route uses), never on the hub thread: the hub's work
and its queues are the same with them and without, and a connection that
asks pays for itself alone. Pricing an option (the implied volatility and
the four Greeks) took about 3 microseconds in a release build on an
Apple M4 host (28 December 2026), so an account with 500 options costs
its connection about 1.5 ms a view.

First built with no Greeks on WS: priced in every view on the hub thread,
for every subscriber whether it read them or not, they were too heavy.
Asked for, and off the hub, neither holds.

### 5. `positionId`: stable and instrument based

A position is netted per account and instrument (one way mode), so its
id is the instrument id in decimal (`"9"`), opaque to clients and stable
for the run: a position that goes flat and reopens keeps its id, as the
ledger counters the row shows (section 2) are the instrument's. Clients
poll by id, so an id that changed at every reopening (a lifecycle id)
would force them to list again to find it. A hedge mode (issue #35)
extends it without breaking one way accounts: `"<instrument>:long"` and
`"<instrument>:short"` for a hedged account, the bare instrument id for
a one way one. Clients must not parse it; the docs say so.

### 6. ADL closes over REST: `GET /api/v1/fills?adl=true`

An ADL close is not a fill of an order, so it stays out of the fills by
default and a client that sums them is not changed. `adl=true` adds the
account's `adlClose` reports in their place in the store (`type`
`adlClose`, with its `lots`, `position`, `cash` and `atMark`), paged
with the fills; any value but `true` or `false` is 400 `Unsupported`.
A liquidation order's fill already shows as a fill with `session` 0;
the route's description says so. The account view does not list them:
it is a state, and the closes are events with their own paging. The
WebSocket view sends each one as it happens (gateway.md 13.8.4).

### 7. Per instrument Greeks in market data, when asked

`greeks: true` on a market data `subscribe` (scopes `instruments` and
`all`) adds to each option's `mark` frame, live and after a book
snapshot, `greeks: {forward, iv, delta, gamma, vega, theta}` per unit of
the underlying, the `unit` of section 3 with the forward and volatility
it comes from; `iv` is absent when no volatility prices the mark. The
last `subscribe` of an instrument decides, and `unsubscribe` forgets it.
The scopes `definitions` and `reference` send no marks, so with `greeks`
they are `error` `Unsupported:greeks`. `GET /api/v1/marks` takes
`includeGreeks=true` for the same object on every option's mark.

Each is computed from the mark event the frame shows, on the task that
writes the frame or answers the request. The released feed view (I19),
the hub and every frame of a client that does not ask stay as they were.

### 8. FIX and SBE (second branch)

The same information where it fits each protocol, after REST and WS
ship. No core change; the edges read the hub as REST does
(`HubRequest::AccountView`, `HubRequest::Positions`) and price Greeks
with `positions::greeks_of`.

**FIX 4.4 (gateway.md 12.2).** The dialect's own tags are numbered from
20001 (the last is 20021), so the new ones follow from 20022, not from
5000 as first proposed. Amounts are strings of quanta as `AdlCash
(20012)`, since FIX `Amt` is a decimal and a ledger counter may not fit
64 bits; decimals are published strings.

| Message | Fields |
|---|---|
| in `AN` RequestForPositions | `PosReqID (710)`; `PosReqType (724)` `0` (positions; any other is answered `AO` with `PosReqResult (728)` `4`, not supported); `Account (1)` (the session's, or absent); `ClearingBusinessDate (715)` and `TransactTime (60)`, required by FIX 4.4 and ignored; filters: the instrument as in 12.4, `UnderlyingSymbol (311)`, `PositionKind (20022)` (`0` spot, `1` future, `2` perpetual, `3` option, as SBE `kind`), and `NoPositionIDs (20023)` of `PositionID (20024)` (at most 200; more is `AO` `PosReqResult` `99`); `IncludeGreeks (20025)` `Y`/`N`, `N` by default |
| out `AO` RequestForPositionsAck | `PosReqID`, `PosMaintRptID (721)` = `PosReqID`, `PosReqResult` (`0` valid, `2` no positions, `4` not supported, `99` other with `Text (58)` the S1 name), `PosReqStatus (729)` (`0` completed, `2` rejected), `TotalNumPosReports (727)`, `CollateralSeq (20026)` (the view's `seq`), `NoMissingPositionIDs (20027)` of `PositionID`, and with `IncludeGreeks` `NoUnderlyingGreeks (20028)` of `UnderlyingSymbol`, `Delta (20029)`, `Gamma (20030)`, `Vega (20031)`, `Theta (20032)` |
| out `AP` PositionReport | one per selected position, after the `AO`: `PosReqID`, `PosMaintRptID` = `<PosReqID>:<n>`, `PosReqResult` `0`, `TotalNumPosReports`, `LastRptRequested (912)` on the last, `Account`, `ClearingBusinessDate`, the instrument, `NoPositions (702)` = 1 with `PosType (703)` `TOT` and `LongQty (704)` or `ShortQty (705)` in lots, `SettlPrice (730)` = the mark with `SettlPriceType (731)` `1`; `PositionID (20024)`, `CollateralSeq`, `Basis (20033)`, `EntryPrice (20034)`, `UnrealisedPnl (20035)`, `RealisedPnl (20036)`, `Fees (20037)`, `Funding (20038)`, `InitialMargin (20039)`, `MaintMargin (20040)`; with `IncludeGreeks` on an option: `UnderlyingForwardPrice (20041)`, `ImpliedVol (20042)` and the position's `Delta`, `Gamma`, `Vega`, `Theta` (per unit is per position over `lots * lot * contractSize`) |
| in `BB` CollateralInquiry | `CollInquiryID (909)`, `Account (1)` (the session's, or absent), `TransactTime` |
| out `BA` CollateralReport | `CollRptID (908)` = `CollInquiryID`, `CollInquiryID`, `CollStatus (910)` `3`, `Account`, `AccountSeq (20002)` (the snapshot's `seq`), `PositionCount (20043)`, and when a view was released `CollateralSeq`, `Cash (20044)`, `XyzBalance (20045)`, `Equity (20046)`, `CollateralValue (20047)`, `InitialMargin`, `MaintMargin`; `LiquidationStatus (20008)` and `LiquidationOutcome (20009)` of the last record; `NoSettlements (20048)` of the instrument, `SettlLots (20049)`, `SettlPrice (730)`, `SettlCash (20050)` and `AccountSeq` |

A session has one `AN` and one `BB` served at a time, as one `U1`
(12.8); the `AP`s go in slices of 64 while the live queue is below half,
so thousands of positions never push the session into `SlowConsumer`.
Positions are not paged over FIX: the filters and the id list bound an
answer. `AN`, `AO`, `AP`, `BB`, `BA` and the new fields go into the
published dictionary.

**SBE (gateway.md 13.5).** The next schema `version` (6 or later: 5 went
to the legs of ADR 0028), new templates only, all `sinceVersion` that
version; the edge refuses a 108 or 109 whose header names an
older version (`EdgeReject` `Unsupported`), as the trigger templates in
version 3. The answers go only to the requesting session, so a version 4
client that never asks never sees them.

| Template | Fields |
|---|---|
| in 108 `PositionsRequest` | `requestId u64`, `instrument u32` (`0xFFFFFFFF` none), `underlying char[8]` (empty none), `kind u8` (`255` none), `includeGreeks u8`, `limit u16` (0 is 100; at most 1,000), `cursor u32` (`0xFFFFFFFF` first page); group `positionIds` of `positionId char[24]` (at most 200) |
| in 109 `CollateralRequest` | `requestId u64` |
| out 131 `PositionReport` | `requestId`, `seq`, `t` (the view's), `instrument u32`, `positionId char[24]`, `lots i64`, `basis`, `realised`, `fees`, `funding` (`Quanta128`), `hasMark u8` with `mark Dec128` and `upnl Quanta128`, `entryPrice Dec128`, `hasMargin u8` with `im`, `mm`, `hasGreeks u8` with `forward`, `iv` (`hasIv u8`), `delta`, `gamma`, `vega`, `theta` (`Dec128`, the position's) |
| out 132 `PositionsEnd` | `requestId`, `seq`, `t`, `count u32`, `next u32` (`0xFFFFFFFF` last page), `reason u16` (S1, `0xFFFF` none: `Unsupported` for a request that is not valid); groups `missing` of `positionId char[24]` and `greeks` of `underlying char[8]` with `delta`, `gamma`, `vega`, `theta` |
| out 133 `CollateralReport` | `requestId`, `seq`, `t`, `positionCount u32`, `hasCollateral u8` with `collateralSeq`, `collateralT`, `cash`, `xyz`, `equity`, `collateral`, `im`, `mm` (`Quanta128`), `hasLiquidation u8` with `state`, `outcome` (`uint8`, as `LiquidationStatus` 123) and its `seq`, `t`; group `settled` of `seq`, `t`, `instrument`, `lots i64`, `price Dec128`, `cash Quanta128` |

Paging, filters, `missing` and the Greeks are REST's (section 1), with
the cursor a `u32` (the last row's instrument) since a fixed block has
no free text; a hedge mode would widen it with a new template. Every
enumerated field stays a plain `uint8` with its values listed (13.5).

## Compatibility

`collateral.positions` on the WS `accountSnapshot` and `collateral`
messages is a new field, absent when empty. Server frames have no
`deny_unknown_fields`, and the frontend decoder
(`frontend/src/wire/orders.ts`) reads the fields it knows, so a client
before it is not changed. `GET /api/v1/fills` answers as before without
`adl`. S1 gains `UnknownPosition` (34), appended. The OpenAPI document
gains `getAccount`, `listPositions`, `getPosition`, the `adl` query
parameter and their schemas.

QA 35 changed the 1.2.0 REST answers additively: `ErrorBody` gains the
optional `param` and `detail`; a REST row's `im` and `mm` are present
(`"0"`) where they were absent under M2; the per underlying `greeks`
add the linear positions' delta (a value change of an existing field,
which 1.2.0 documented as options only); `kind` accepts any case; and
`GET /api/v1/positions/{positionId}` with an id that is not one is 400
instead of 404. No field is renamed or removed and no format changes.

`greeks` on `subscribe` is optional, and no frame changes without it. A
client frame has `deny_unknown_fields`, so a server before 1.2.80 answers
a `subscribe` that carries it with `error` `Unsupported`: a client that
must work with both sends it again without the field.

## Alternatives

- **One `GET /api/v1/account` with every position.** Rejected: a
  polling client would read thousands of rows to see a margin change,
  and could not filter or page.
- **Greeks in every collateral view, for every subscriber.** Built
  first, then rejected: priced on the hub thread at every view for every
  held option whether read or not (section 4). They are now sent to a
  connection that asks and priced on its task.
- **Economics on the `position` rows.** A `position` update is sent on
  a record (a fill, an ADL, an expiry), not on a mark, so its `upnl`
  would be stale between fills, and the snapshot's positions and its
  collateral view have different `seq`s. Rejected.
- **A lifecycle `positionId`** that changes when a position goes flat
  and reopens: rejected in section 5.
- **A new core output with the ledger's positions.** Exact by
  definition, but it changes the output stream, so every recorded run's
  hashes and the fingerprints. Rejected: the hub reaches the same values
  with the ledger's functions.
- **Greeks of the core's Asian, discounted mark.** It needs the rate,
  the fixings and their window at the edge, and the core's private
  reference state. Rejected for now; the European proxy is documented.
- **FIX `PosAmt` (753) for the amounts.** Its types (`FMTM`, `TVAR`,
  `PREM`, ...) do not name the ledger's counters, and `PosAmt` is a
  decimal; custom string tags of quanta are exact and say what they
  hold.
