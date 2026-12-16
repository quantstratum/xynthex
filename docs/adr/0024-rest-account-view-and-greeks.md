# ADR 0024: the REST account view, position economics and option Greeks

Status: accepted (issue #38).

## Context

- The WebSocket account view (`subscribe {scope: "account"}`,
  gateway.md 13.8.4) answers an `accountSnapshot` (open orders and
  triggers, positions in lots, the last released collateral view with
  per position margins, the last liquidation record, the last
  settlements) and then live updates. REST had none of it, so a REST
  only client could not see what it holds or how close it is to
  liquidation (`GET /api/v1/orders`, `/triggers` and `/equity` covered
  the rest).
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
- Replay determinism is fixed: nothing here may change a core input, a
  record, a tape or a fingerprint.

## Decision

### 1. One route, `GET /api/v1/account`, from the WS snapshot

One consistent snapshot, not `positions`, `collateral`, `settlements`
and `liquidation` routes: four calls would read four instants, and a
client checking its margin against its positions needs one.

The hub answers a new `HubRequest::AccountView { account }` with the
same `AccountSnapshot` an account view connection gets
(`Hub::account_view`: the store's state at its latest record and the
last collateral view released to the account), without subscribing a
queue and without the equity curve (REST has `GET /api/v1/equity`). The
WS connection and the route convert it with one function,
`AccountView::of_snapshot` (`crates/xynthex-ws/src/account.rs`); the
REST answer is the snapshot frame's fields but its `id`, `type` and
`equityHistory` (`AccountView::answer`). So at the same `seq` the two
are equal by construction; `rest_and_ws_read_one_account_snapshot`
(`crates/xynthex-scenarios/tests/gateway_feeds.rs`) asks a real hub for
both at one step and compares them field by field.

The route is in tag `Account`, needs a bearer of a trading account with
the `trade` scope (401 `NotAuthorized`, 403 `MissingScope`, 403
`NotExternal` for an operator token or an account with no store) and
answers 503 as the other hub queries. The answer always has every
array, possibly empty; `collateral` and `liquidation` are `null` when
none.

### 2. Position economics on the collateral view, priced by the hub

Each collateral view, live and in the snapshot (so on WS and REST),
gains `positions: [PositionView]`, one row per open position: `lots`,
`basis`, `entryPrice`, `mark`, `upnl`, `realised`, `fees`, `funding`,
and `greeks` for an option. They go on the collateral view, not on the
`position` rows, because they are priced, like `margins`, at the marks
committed with the view's input: a row of the collateral view has that
view's `seq` and agrees with its `equity`, `im` and `mm`. The `position`
rows and updates stay lots only, driven by the account's records.

The hub's `Committed` now keeps the ledger's `Position` per tracked
account and instrument and follows it with the ledger's own functions,
made public for it: `apply_to_position` (a fill, then `realised` and
the leg's `fee` added as the ledger adds them), `apply_adl_to_position`
(an ADL close: the released basis and realised amount, extracted from
`stage_adl`, which now calls it) and the funding rounding of
`round_flow` on the `FundingRecord`'s per account flows; an expiry
removes the instrument. `upnl` is the ledger's `upnl` (the new free
function `upnl_of`, which `Ledger::upnl` calls). A flat position keeps
its counters, as the ledger's does, so a position reopened later shows
the instrument's cumulative `realised`, `fees` and `funding`, as the
ledger does. `the_views_positions_are_the_ledgers` checks the hub's row
against a core `Ledger` after an open, a reduction, a flip, a funding
flow and an ADL close.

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

### 3. Option Greeks

For an option position the hub prices, once per option mark:

- the **undiscounted Black-76** of `b76`: no rate, no discount and no
  averaging, on the forward `F` published with the option's last mark
  (its `MarkEvent.forward`, the `OptionForward` of its expiry at that
  mark event), the strike `K` and `tau`, the time from that mark to the
  expiry in years of 365 days (the core's `tau`);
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
  contractSize`; and per underlying, `collateral.greeks`, the sum of the
  positions' values (futures, perpetuals and spot are not in it).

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
Black-76 price at 0.8 recovers `iv` 0.8 and `b76`'s Greeks.

### 4. ADL closes over REST: `GET /api/v1/fills?adl=true`

An ADL close is not a fill of an order, so it stays out of the fills by
default and a client that sums them is not changed. `adl=true` adds the
account's `adlClose` reports in their place in the store (`type`
`adlClose`, with its `lots`, `position`, `cash` and `atMark`), paged
with the fills; any value but `true` or `false` is 400 `Unsupported`.
A liquidation order's fill already shows as a fill with `session` 0;
the route's description says so. The account view does not list them:
it is a state, and the closes are events with their own paging.

### 5. Not done: per instrument Greeks in market data

Greeks of every listed option in `GET /api/v1/marks` or a new route
would price every option of the feed at every mark on the hub thread,
for any number of feeds, whether held or not, and would add fields to
the released feed view (I19). Here the hub prices only the options an
account with collateral views holds, once per mark. Left for a later
issue.

## Compatibility

New fields only, absent when empty: `collateral.positions` and
`collateral.greeks` on the WS `accountSnapshot` and `collateral`
messages. Server frames have no `deny_unknown_fields`, and the frontend
decoder (`frontend/src/wire/orders.ts`) reads the fields it knows, so a
client before them is not changed. `GET /api/v1/fills` answers as
before without `adl`. The OpenAPI document gains `getAccount`, the `adl`
query parameter and the schemas of the account view.

## Alternatives

- **Economics on the `position` rows.** A `position` update is sent on
  a record (a fill, an ADL, an expiry), not on a mark, so its `upnl`
  would be stale between fills, and the snapshot's positions and its
  collateral view have different `seq`s. Rejected.
- **A new core output with the ledger's positions.** Exact by
  definition, but it changes the output stream, so every recorded run's
  hashes and the fingerprints. Rejected: the hub reaches the same values
  with the ledger's functions.
- **Greeks of the core's Asian, discounted mark.** It needs the rate,
  the fixings and their window at the edge, and the core's private
  reference state. Rejected for now; the European proxy is documented.
