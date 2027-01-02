# REST order entry with curl

Every order action of the WebSocket order entry is also a plain HTTPS
call with your API key: place, replace and cancel limit and market
orders (post only and reduce only too), stops, stop limits and take
profits, cancel all your orders at once, list your open orders and
triggers, read one order and your fills, and read your account view
(positions, collateral and margin, liquidation, settlements and option
Greeks). The design is ADR 0022 (`docs/adr/0022-rest-order-entry.md`)
and, for the account view, ADR 0024, the reference
`docs/design/gateway.md` 13.8.5 and the OpenAPI document
(`/api/v1/openapi.json`, tag `Orders`).

## What to know first

- **Every call needs your key,** market data included: `GET
  /api/v1/instruments`, the book, trades, candles, marks, the index and
  the funding answer 401 `NotAuthorized` without a valid bearer, and 403
  `MissingScope` with an API key that has only the `account` scope (a
  key needs `trade` for `/api/v1`). The server authenticates every
  client, so there is no anonymous market data; `GET /api/v1/status`
  and `GET /api/v1/openapi.json` are the only open routes.

- **Units.** Quantities are lots and prices are ticks, as on the
  WebSocket, written as strings of digits (`"qty": "1"`, `"price":
  "101250"`). `GET /api/v1/instruments` gives each instrument's id
  (`instrument`), `tick` and `lot`.
- **One net position per instrument, or two legs.** By default your
  account holds one signed position in each instrument (one way mode),
  on every protocol: a buy while short reduces or closes the short, and
  never opens a separate long. In hedge mode it holds a long and a short
  leg in each derivative at once, and each order names its own: see
  [Hedge mode](#hedge-mode).
- **Your REST session.** Your first order request opens a REST order
  session for your account; the server keeps it for the run and sends
  all your REST order requests through it. It has a slot of its own: it
  never takes the slot of your web, WebSocket, FIX or SBE sessions, and
  they never take its, whichever opens first. `GET /api/v1/session`
  shows it.
- **Cancel on disconnect.** The REST session has no connection; it ends
  when you close it (`DELETE /api/v1/session`), the operator closes it,
  or the server stops. Then its open orders and triggers are cancelled
  (the server's `gateway.rest_orders.cod`, `on` by default). Your next
  order request opens a new REST session.
- **Synchronous answers.** Each call answers with what the venue did:
  200 `accepted`, 400 refused by the server before the venue (the
  WebSocket's `edgeReject` reason, or a request that is not the route's
  JSON; `param` names the field, see Errors), 422 rejected by the venue (the
  WebSocket's reason, such as `InsufficientCollateral`), 202 `pending`
  when the venue did not answer in time (retry with the same `clOrdId`
  or read the order). The answer holds the order's state and the
  reports, as the WebSocket sends them.
- **Idempotency by `clOrdId`.** Sending the same `POST` again with the
  same `clOrdId` and body gives the first answer again, with the header
  `Idempotency-Replayed: true`; a different body under a used
  `clOrdId` is 409 `DuplicateClOrdId`. A `clOrdId` is yours for the
  REST session's life: use a new one for each new order.
- **Runs.** The venue trades in runs of about 20 minutes. At each new
  run your account keeps its balances and open positions (under the new
  run's instrument ids: match them by `symbol`); its orders and triggers
  are cancelled at the run's end, fills start afresh (an earlier run's
  stay readable with `runId`, below), and your API keys keep working. Ids are per run: `GET /api/v1/instruments` answers the
  `runId` they belong to, and `POST /api/v1/orders` takes `symbol` in
  place of `instrument`, so an order never lands on the instrument an
  old id names in a new run. An expiry inside a run settles the futures
  and options of that date (cancelled orders with `cancelReason`
  `expired`, positions closed at the settlement price, the next date
  listed). See
  [Runs](web-accounts.md#runs) for what carries over, the
  `/api/v1/status` fields to plan around and what to do at a run
  change.
- **Your orders from other sessions.** `GET /api/v1/orders` lists the
  open orders of every session of your account. A cancel by `orderId`
  reaches any of them; a replace, or a cancel by `clOrdId`, only the
  REST session's own.

## Walkthrough

Set the server and your API key (the web app makes one under **API
Keys**):

```sh
BASE=https://xynthex.quantstratum.com
TOKEN=your-api-key
auth="Authorization: Bearer $TOKEN"
```

Find an instrument and its book:

```sh
curl -s -H "$auth" "$BASE/api/v1/instruments?status=active" \
  | jq -c '.instruments[] | {instrument, symbol, kind, tick, lot}'
ID=0
curl -s -H "$auth" "$BASE/api/v1/book/$ID" \
  | jq -c '{bids: [.book.levels[] | select(.side == "bid")][:3], asks: [.book.levels[] | select(.side == "ask")][:3]}'
```

Place a resting limit buy (`tif` is `gtc` unless you say `ioc` or
`fok`):

```sh
curl -s -H "$auth" -H 'Content-Type: application/json' -X POST "$BASE/api/v1/orders" \
  -d "{\"clOrdId\":\"1\",\"instrument\":$ID,\"side\":\"buy\",\"qty\":\"1\",\"ordType\":\"limit\",\"price\":\"1\"}" \
  | tee order.json | jq '{outcome, orderId, status, leaves}'
ORDER=$(jq -r .orderId order.json)
```

Send it again: the same answer, marked as a replay, and no second
order:

```sh
curl -s -i -H "$auth" -H 'Content-Type: application/json' -X POST "$BASE/api/v1/orders" \
  -d "{\"clOrdId\":\"1\",\"instrument\":$ID,\"side\":\"buy\",\"qty\":\"1\",\"ordType\":\"limit\",\"price\":\"1\"}" \
  | grep -i idempotency-replayed
```

List your open orders, then read this one by its id or by yours:

```sh
curl -s -H "$auth" "$BASE/api/v1/orders" | jq '.orders'
curl -s -H "$auth" "$BASE/api/v1/orders/$ORDER" | jq '.order'
curl -s -H "$auth" "$BASE/api/v1/client-orders/1" | jq '.order'
```

Replace it (a new price and quantity), by order id or by client id.
A replace is a full cancel and replace, as FIX `35=G`: the body must
carry both `price` and `qty`; a body without either is a 400
`Unsupported` naming the missing field. `qty` is the new **open**
quantity: what is left to trade, without the lots already filled (not
the total of FIX 4.4). To change only the price, send the order's
current `leaves`, not the `qty` you placed: an order of 6 with 3 filled
has `leaves` 3, and a replace with `qty` 6 would leave 6 more to trade,
9 in all:

```sh
curl -s -H "$auth" -H 'Content-Type: application/json' -X PUT "$BASE/api/v1/orders/$ORDER" \
  -d '{"price":"2","qty":"2"}' | jq '{outcome, orderId, status, leaves}'
curl -s -H "$auth" -H 'Content-Type: application/json' -X PUT "$BASE/api/v1/client-orders/1" \
  -d '{"price":"3","qty":"1"}' | tee order.json | jq '{outcome, orderId, status, leaves}'
ORDER=$(jq -r .orderId order.json)
```

Cancel it by client id (or `DELETE /api/v1/orders/$ORDER`); a second
cancel is the venue's `UnknownOrder`:

```sh
curl -s -H "$auth" -X DELETE "$BASE/api/v1/client-orders/1" | jq '{outcome, status}'
curl -s -H "$auth" -X DELETE "$BASE/api/v1/orders/$ORDER" | jq '{outcome, reason}'
```

A market order (no price, no `tif`) trades at once against the book,
or is rejected with `NoOppositePrice` when the book has no ask. A
`price` on it is 400 `InvalidPrice` and a `tif` 400 `Unsupported`,
each naming its field in `param`; neither is ignored:

```sh
curl -s -H "$auth" -H 'Content-Type: application/json' -X POST "$BASE/api/v1/orders" \
  -d "{\"clOrdId\":\"2\",\"instrument\":$ID,\"side\":\"buy\",\"qty\":\"1\",\"ordType\":\"market\"}" \
  | jq '{outcome, reason, status, cumQty, fills: [.reports[] | select(.type == "fill")]}'
```

IOC and FOK orders never rest, and the venue answers them by what
trades at once (the same on the WebSocket, FIX and SBE; the rule is the
venue's and part of every run's record, so it does not change):

- **Nothing trades** (no ask at or below your buy's price, no bid at or
  above your sell's, or for a FOK not enough to fill all of it): 422
  `rejected`, one `orderRejected` with `reason` `BookRefused`, `text`
  `InsufficientLiquidity` and the book's `subCode`. The order was never
  accepted: no `orderAccepted`, no `orderDone`, nothing to cancel.
- **Part trades** (an IOC only): 200 `accepted`: `orderAccepted`, each
  `fill`, then `orderDone` with `cancelReason` `iocRemainder`; `status`
  `cancelled`, `cumQty` what traded.
- **All of it trades:** 200 `accepted`, `status` `filled`.

An order never trades with another order of your own account (self-trade
prevention, on every protocol): the incoming order stops where it would
meet yours, and yours keeps resting.

- **Nothing traded before:** 422 `rejected`, one `orderRejected` with
  `reason` `BookRefused` and `text` `SelfTradePrevention`, for a limit
  or a market order. A FOK that finds only your own order is refused
  with `text` `InsufficientLiquidity` instead.
- **It traded with others first:** 200 `accepted` with those fills, then
  `orderDone` with `cancelReason` `selfTradePrevention`: the rest is
  cancelled and does not rest.
- **A replace whose new price meets your own order first:** 422
  `rejected`, one `replaceRejected` with `reason` `BookRefused`, then
  `orderDone` with `cancelReason` `replaceRejected`. The order you were
  replacing is cancelled (`status` `cancelled`, `leaves` 0); your other
  order keeps resting. After any other `replaceRejected` the order stays
  as it was.

A FOK fills whole or is rejected; it never trades in part. A market
order is an IOC at the opposite side within the venue's collar: with an
empty side it is 422 `NoOppositePrice`, otherwise as an IOC.

Price band (ADR 0027). On the spot book, the futures and the perpetual
no order trades more than 5 % away from the instrument's last mark: a
buy may not be priced above `mark * 1.05`, a sell not below
`mark * 0.95` (on the tick grid). A resting order (or a replace) priced
beyond that is 422 `PriceBand` and nothing trades. A market order, an
IOC or a FOK is clipped to the band instead: it trades what the band
allows, the rest is cancelled (`orderDone` with `cancelReason`
`priceBand`), and if nothing inside the band can trade it is 422
`PriceBand`. A buy far below the mark (or a sell far above it) still
rests: only the side that takes liquidity is banded. On an option the
distance is 5 % of the index on either side of the option's mark, since
the mark may be a few cents or 0, or 10 % of the mark if that is more.

Margin of a resting order (QA N25). A resting order on a future, the
perpetual or an option takes the initial margin of your position as if
it had filled, valued at the mark: a buy below the mark (a sell above
it) needs as much as one at the mark, and a buy above the mark (a sell
below it) also needs what it would lose against the mark. When your
account falls below its maintenance margin, at the next mark its
resting orders that do not reduce a position are cancelled, their
`orderDone` with `cancelReason` `reduceOnly`.

Closing at a loss (QA N32). An order that reduces a position needs no
initial margin, and at the mark or better it always passes. Priced
through the mark, it must be payable: what it loses against the mark
plus its fee, with what your resting orders would lose, may not exceed
your collateral (your equity when you sell an option you hold). A
`gtc` order or a replace that does not fit is 422
`InsufficientCollateral`. A market order, an IOC or a FOK is clipped to the
worst price you can pay, and is 422 `InsufficientCollateral` when nothing
trades there. If your collateral falls while an order rests, the order is
cancelled at the next mark once its loss no longer fits (`orderDone` with
`cancelReason` `reduceOnly`).

Post only and reduce only (ADR 0023). `postOnly` rests the order or
rejects it: one that would trade at once is 422 `PostOnlyWouldCross`
and nothing trades. `reduceOnly` lets the order only reduce your
position on the instrument: one that would increase it (with no
position, any order) is 422 `ReduceOnlyWouldIncrease`; a resting one
your position no longer covers is cancelled, its `orderDone` with
`cancelReason` `reduceOnly`. The spot book holds balances and no
position, so `reduceOnly` `true` on it is 400 `Unsupported` with
`param` `reduceOnly` (the reduce only example below names the perpetual by its symbol). Both are false when absent, and a replace
keeps them (a replace that would break them is 422 `replaceRejected`
with the same reasons, and the order stays as it was):

```sh
curl -s -H "$auth" -H 'Content-Type: application/json' -X POST "$BASE/api/v1/orders" \
  -d "{\"clOrdId\":\"3\",\"instrument\":$ID,\"side\":\"buy\",\"qty\":\"1\",\"ordType\":\"limit\",\"price\":\"1\",\"postOnly\":true}" \
  | jq '{outcome, reason, status}'
curl -s -H "$auth" -H 'Content-Type: application/json' -X POST "$BASE/api/v1/orders" \
  -d "{\"clOrdId\":\"4\",\"symbol\":\"XYZ-PERP\",\"side\":\"sell\",\"qty\":\"1\",\"ordType\":\"market\",\"reduceOnly\":true}" \
  | jq '{outcome, reason, status}'
```

Iceberg orders (ADR 0031). `displayQty` on a `limit` `gtc` order is how
many lots the book shows at a time; the rest is hidden. Each time what
shows is filled, the same quantity shows again at the back of the queue
of its price. One incoming order can take several of these in one go: a
`fill` for each. It is at most `qty` and at least a hundredth of it,
else 422 `InvalidDisplayQty`. A replace keeps it, and one that changes
the price or the quantity, a smaller one too, sends the order to the back
of the queue. The hidden part is in no public market data; your own
`orderAccepted` and open orders carry `displayQty`. SBE has the same field
(schema version 6, 0 for none) and FIX has `MaxFloor (111)`:

```sh
curl -s -H "$auth" -H 'Content-Type: application/json' -X POST "$BASE/api/v1/orders" \
  -d "{\"clOrdId\":\"6\",\"instrument\":$ID,\"side\":\"buy\",\"qty\":\"100\",\"ordType\":\"limit\",\"price\":\"1\",\"displayQty\":\"10\"}" \
  | jq '{outcome, reason, status}'
```

Cancel all your REST session's open orders at once (ADR 0023), or only
those on one `instrument` and of one `side`; `triggers=true` also
cancels its open triggers on them. Orders of your other sessions stay.
The answer counts what it cancelled (`orders`, `triggersCancelled`)
after each cancelled order's `orderDone` (`cancelReason` `massCancel`);
nothing open is `orders` 0, not an error. An `instrument` the run does
not list is 422 `UnknownInstrument` (a `massCancelRejected` in
`reports`), as a new order on it is, and nothing is cancelled:

```sh
curl -s -H "$auth" -X DELETE "$BASE/api/v1/orders?instrument=$ID&side=buy" \
  | jq '{outcome, orders, triggersCancelled}'
curl -s -H "$auth" -X DELETE "$BASE/api/v1/orders?triggers=true" \
  | jq '{outcome, orders, triggersCancelled}'
```

Your fills, every session's, oldest first, a page at a time (`from` is
the `acctSeq` to start at, `limit` at most 1,000; the next page starts
at `through + 1`):

```sh
curl -s -H "$auth" "$BASE/api/v1/fills?limit=10" | jq '{through, latest, fills}'
```

A fill with `session` 0 is a liquidation order's: the venue sold XYZ you
held or closed part of your position. Positions closed by auto-deleveraging are not fills
of an order; add `adl=true` to list them in their place, as the
WebSocket `adlClose` reports (`type` tells the two apart):

```sh
curl -s -H "$auth" "$BASE/api/v1/fills?adl=true" | jq '.fills[] | select(.type == "adlClose")'
```

Auto-deleveraging can close part or all of your position when an account on
the other side is below zero and the book does not close it, in the live
market after 30 s, or at once when the insurance fund does not cover every
such account. You did not send an order and you get no fill, so watch for the
message that tells you:

| Interface | The close |
|---|---|
| WebSocket, the order session | `adlClose`, with `instrument`, `side`, `lots`, the `position` you are left with, `cash` and `atMark` (`true`: closed at the mark) |
| FIX | an execution report (`35=8`) with `150=F` and `58=AutoDeleverage` |
| SBE | `AdlClose` |
| REST | `type` `adlClose` in `/api/v1/fills?adl=true` |

Your resting orders on that instrument are cancelled first, with the reason
`autoDeleverage`. If the position was a hedge, its other leg stays open and
your exposure can change sign: read `position` and hedge again.

Fills of an earlier run. The page above is the current run's; the
server also keeps every run's fills per account in its history store,
so you can audit cash that moved in a run that ended. `GET
/api/v1/runs` lists the runs, newest first (the current one `running`,
`ended` ones with their end, `interrupted` when the server stopped
without ending it), with their wall clock (`startWall`, `endWall`, Unix
ns) and simulated (`startT`, `endT`, ns) times; page with `before` =
the previous answer's `next` until `next` is `null` (`limit` 1 to 100).
`GET /api/v1/fills?runId=<id>` then reads that run's fills with the
same fields, the same `from`, `limit` and `adl` and the same `acctSeq`s
as that run served them; the answer names its `runId`, and its
`latest` is your last store position of that run as the run served it:
the `acctSeq` of your last report, a fill or not. So a `through` you
saved during the run pages on unchanged: if the run's last report was
an order cancel at `acctSeq` 10 after a fill at 9, the run served
`through` and `latest` 10, and `from=11` on the history is an empty
page with `latest` 10, as live. A run the server stopped without
ending (`interrupted`) has no end mark: its `latest` is the `acctSeq`
of its last stored fill. `runId` is a UUID, as `GET /api/v1/runs`
lists it: anything else is a 400 `Unsupported` with `param` `runId`
and `detail` saying what it takes; a well formed id the server does
not know is a 404 `UnknownRun` with `param` `runId`; a server without
a history store answers 503 `Unsupported:history`.

```sh
curl -s -H "$auth" "$BASE/api/v1/runs?limit=5" | jq '.runs[] | {runId, status, endWall}'
PREV=$(curl -s -H "$auth" "$BASE/api/v1/runs" | jq -r '[.runs[] | select(.status != "running")][0].runId')
curl -s -H "$auth" "$BASE/api/v1/fills?runId=$PREV&limit=100" | jq '{runId, through, latest, fills}'
```

The server keeps the newest 100,000 fills of each account across runs
by default (its `history.retention.account_rows`): when older ones were
dropped, a page that asked for them carries `oldest`, the first
`acctSeq` still kept of that run. Your realised PnL, fees and funding of
the run before this one are `previousRun` of `GET /api/v1/account`
(below).

Triggers. A stop (market sell when the mark falls to a level), a stop
limit (limit buy when the last trade rises to a level) and a take profit
pair on the index that cancel each other (`oco`, any id you choose for
the group) and may only reduce your position (`reduceOnly`). A reduce
only trigger sends at most your position when it fires (none when you
have no position to reduce), and it is cancelled (`triggerCancelled`
with `reason` `reduceOnly`) as soon as a trade closes your position or
turns it to the trigger's own side, so a stop left over from a closed
position never closes the next one. One placed while you have no
position waits for it:

```sh
post_trigger() {
  curl -s -H "$auth" -H 'Content-Type: application/json' -X POST "$BASE/api/v1/triggers" -d "$1" \
    | jq '{outcome, reason, triggerId, clOrdId}'
}
post_trigger "{\"clOrdId\":\"10\",\"instrument\":$ID,\"side\":\"sell\",\"qty\":\"1\",\"source\":\"mark\",\"op\":\"atOrBelow\",\"level\":\"1\",\"ordType\":\"market\"}"
post_trigger "{\"clOrdId\":\"11\",\"instrument\":$ID,\"side\":\"buy\",\"qty\":\"1\",\"source\":\"last\",\"op\":\"atOrAbove\",\"level\":\"1000000000\",\"ordType\":\"limit\",\"price\":\"1\",\"tif\":\"gtc\"}"
post_trigger "{\"clOrdId\":\"12\",\"instrument\":$ID,\"side\":\"sell\",\"qty\":\"1\",\"source\":\"index\",\"op\":\"atOrAbove\",\"level\":\"1000000000\",\"ordType\":\"market\",\"reduceOnly\":true,\"oco\":\"7\"}"
post_trigger "{\"clOrdId\":\"13\",\"instrument\":$ID,\"side\":\"sell\",\"qty\":\"1\",\"source\":\"index\",\"op\":\"atOrBelow\",\"level\":\"1\",\"ordType\":\"limit\",\"price\":\"1\",\"reduceOnly\":true,\"oco\":\"7\"}"
curl -s -H "$auth" "$BASE/api/v1/triggers" | jq '.triggers'
curl -s -H "$auth" -X DELETE "$BASE/api/v1/triggers/11" | jq '{outcome, reports}'
```

Your REST session, and its close (which cancels its open orders and
triggers with cancel on disconnect on):

```sh
curl -s -H "$auth" "$BASE/api/v1/session"
curl -s -H "$auth" -X DELETE "$BASE/api/v1/session"
```

## The account view and your positions

`GET /api/v1/account` is your account at one `seq`, small enough to poll:
the totals of your last collateral view, your last liquidation record,
your last settlements at expiry and how many positions you hold.

```sh
curl -s -H "$auth" "$BASE/api/v1/account" | jq '{seq, positionCount, collateral, liquidation, settled, previousRun}'
```

- **The previous run.** When your account was carried from the run
  before this one, `previousRun` holds that run's `runId` and what the
  account realised (`realised`: fills, auto-deleveraging closes and
  settlements at expiry), paid in fees (`fees`) and received in funding
  (`funding`, negative when paid) over every position of that run, in
  cash quanta: the cash it moved besides deposits. Its fills are
  `GET /api/v1/fills?runId=` with that id. It is absent in a run that
  did not continue from another.

- **Liquidation risk.** `collateral.equity` against `collateral.mm`
  (cash quanta, `10^-cashDecimals` USDC; `GET /api/v1/run` gives
  `cashDecimals`): below `mm` the venue liquidates the account.
  `collateral.im` is what new orders must leave covered. `liquidation` is
  `null`, or `{state, outcome, seq, t}` of the last liquidation record:
  `state` is `started` while the venue is working on the account
  (`outcome` `open` after a try that could not close enough; it tries
  again at the next mark) and `ended` once it is done (`recovered` when
  the account is healthy again).
- **Two `seq`s.** The top level `seq` is the input of your account's
  last record (an order or trigger report, a fill, an ADL close, a
  liquidation record, a settlement): the WebSocket `accountSnapshot`'s
  `seq`. It does not move when only the marks move. `collateral.seq` is
  your collateral view's: it moves with the marks, and it is the `seq`
  of the WebSocket `collateral` message and of `GET /api/v1/positions`.
  To follow equity and margin, compare `collateral.seq`; to follow
  orders and fills, the top level `seq`.
- **Right after a fill.** The collateral view is computed with the
  marks, about once per simulated second, so for up to about a second at
  speed 1 the `collateral` here and all of `GET /api/v1/positions` can
  be from before a fill you already have. Do not take a missing position
  for an order that did not trade: the order's answer says what filled.
  The view includes a fill once its `seq` (`collateral.seq` here, `seq`
  in `/positions`) is greater than the `seq` of the `fill` report.
  `positionCount` does not wait for it. A `seq` compares only within
  one run.

`GET /api/v1/positions` lists your open positions, in instrument order,
from your last collateral view; `seq` and `t` are that view's, so when
`seq` has not changed nothing has. Each row has:

- `positionId`: use it to read the position again. It is the instrument
  id, or `<id>:long` and `<id>:short` in hedge mode, where a row also has
  `positionSide`; treat it as an opaque string;
- `lots`, `basis` (the signed cash value at your entry prices),
  `entryPrice` (the average entry price, USDC per unit of the
  underlying, the premium per unit for an option), `mark` and `upnl`
  (unrealised PnL at that mark), and the cumulative `realised`, `fees`
  and `funding` of the instrument; amounts in cash quanta, prices as
  decimal strings (see the units table below);
- `im` and `mm`, the position's margin under the M2 rule, on every row:
  `"0"` for a position with no margin (spot, a long option). A server
  run under the scenario margin rule margins the account as one
  portfolio and sends them on no row.

`realised` excludes fees and funding. The web's Positions panel shows
these rows from the WebSocket `collateral` view: its **Avg entry** is
`entryPrice`, its **uPnL** is `basis` valued at the mark shown, and its
**rPnL net** column is `realised` minus `fees` (before funding), so it
differs from `realised` by the fees paid.

```sh
curl -s -H "$auth" "$BASE/api/v1/positions" | jq '{seq, next, positions}'
```

Filters combine: `instrument=<id>`, `underlying=XYZ` (or the id of an
instrument on it), `kind=spot|future|perpetual|option` (any case, so
the `Option` of `GET /api/v1/instruments` works), and a list of ids,
`positionId` repeated or `ids` comma separated (at most 200); ids you
do not hold are listed in `missing`. A page holds `limit` rows (100
by default, at most 1,000); pass `next` back as `cursor`, with the same
filters, for the next page (`next` is `null` on the last).

```sh
curl -s -H "$auth" "$BASE/api/v1/positions?kind=option&underlying=XYZ&limit=50" | jq '{next, n: (.positions | length)}'
curl -s -H "$auth" "$BASE/api/v1/positions?positionId=1&positionId=9&ids=12" | jq '{positions, missing}'
```

**Option Greeks.** Add `includeGreeks=true`: each option row gets
`greeks` with `forward` (the forward published with the option's last
mark), `iv` (the volatility that prices that mark under Black-76, 0.8
for 80 percent), `unit` (per unit of the underlying) and `position`
(times `lots * lot * contractSize`), each `{delta, gamma, vega, theta}`:
`delta` in units of the underlying, `vega` in USDC per volatility point,
`theta` in USDC per day. The answer's `greeks` is your portfolio's per
underlying, over every position the filters select (every page): the
option positions' Greeks plus the delta of your spot, future and
perpetual positions on that underlying, each its size `lots * lot *
contractSize` in units of the underlying (their gamma, vega and theta
are 0). A spot, future or perpetual row has no `greeks` of its own. With
`kind=option` the totals are the options' alone. Your `xyz` balance in
`GET /api/v1/account` is not a position and is not counted. Greeks are
computed only when you ask; `includeGreeks` takes exactly `true` or
`false`.

```sh
curl -s -H "$auth" "$BASE/api/v1/positions?kind=option&includeGreeks=true" \
  | jq '{greeks, positions: [.positions[] | {positionId, lots, upnl, greeks: .greeks.position}]}'
```

One position, by its id (404 `UnknownPosition` once it is flat; 400
`Unsupported` with `param` `positionId` for a string that is not a
position id, such as `abc`):

```sh
curl -s -H "$auth" "$BASE/api/v1/positions/9?includeGreeks=true" | jq '.position'
```

These routes need the `trade` scope (403 `MissingScope` otherwise) and a
token of a trading account (403 `NotExternal` for the operator's). A
parameter that is not valid is 400 `Unsupported`, naming it (see
Errors); a query parameter the route does not know is ignored, so a
typo in its name is not an error: check the spelling if a filter seems
to do nothing.

The WebSocket account view sends the same rows, without `im` and `mm`,
in each `collateral` message as `positions`. Subscribe with
`{"type":"subscribe","id":1,"scope":"account","greeks":true}` and its
option rows carry `greeks` too, and the message the totals per
underlying.

**Greeks of the market.** The options you do not hold have theirs on the
marks, per unit of the underlying: `GET /api/v1/marks?includeGreeks=true`,
or `"greeks":true` on a WebSocket `subscribe` with scope `instruments` or
`all`, which adds `greeks` (`forward`, `iv`, `delta`, `gamma`, `vega`,
`theta`) to each option's `mark`. A server older than 1.2.80 answers a
`subscribe` with `greeks` by `error` `Unsupported`.

```sh
curl -s -H "$auth" "$BASE/api/v1/marks?includeGreeks=true" | jq '[.marks[] | select(.greeks)][0]'
```

**The book by orders.** `GET /api/v1/book/{id}?orders=true` gives each
level its `orders`, first to trade first: the `orderId` and the lots it
shows. Your own orders are there under the `orderId` your reports carry,
so you can see your place in the queue. To keep it live, add
`"orders":true` to a WebSocket `subscribe` with scope `instruments` or
`all`: each level of a `bookSnapshot` or `bookDelta` then carries its
whole queue, which replaces the one you had. SBE has `Subscribe.orders`
and the message `BookOrders`.

```sh
curl -s -H "$auth" "$BASE/api/v1/book/$ID?orders=true" | jq '.book.levels[0]'
```

**Units.** Numbers are strings, never JSON numbers. Fills keep the order
entry units; the positions and the account use cash quanta and decimal
prices:

| Field | Where | Unit |
|---|---|---|
| `price` | `/fills` (`fill`), orders | ticks of the instrument: times its `tick` is USDC per unit |
| `qty`, `cumQty`, `leaves` | `/fills`, orders | lots |
| `cumCash`, `fee` | `/fills` (`fill`) | cash quanta, signed (a rebate negative) |
| `lots`, `position` | `/fills` (`adlClose`) | lots |
| `cash` | `/fills` (`adlClose`), `settled` | cash quanta, signed |
| `lots` | `/positions` | lots, signed: times `lot * contractSize` is units of the underlying |
| `entryPrice`, `mark` | `/positions` | decimal USDC per unit of the underlying (premium per unit for an option) |
| `basis`, `upnl`, `realised`, `fees`, `funding`, `im`, `mm` | `/positions` | cash quanta, signed |
| `cash`, `equity`, `collateral`, `im`, `mm` | `/account` `collateral` | cash quanta, signed |
| `xyz` | `/account` `collateral` | quanta of `xyzQuantum` |
| `price` | `/account` `settled` | decimal USDC per unit |
| `delta` | Greeks | units of the underlying |
| `gamma` | Greeks | units of the underlying per USDC of the forward |
| `vega`, `theta` | Greeks | USDC per volatility point (0.01), USDC per day |
| `iv` | Greeks | a fraction: 0.8 is 80 percent |
| `seq`, `acctSeq`, `t` | everywhere | digit strings; `t` in simulated ns |

A cash quantum is `10^-cashDecimals` USDC (`GET /api/v1/run`; with
`cashDecimals` 6, a micro USDC).

## Hedge mode

In hedge mode your account can hold a long and a short in the same
perpetual, future or option, for example to run two strategies on one
account. Spot has no legs. Read the mode and set it:

```sh
curl -s -H "$auth" "$BASE/api/v1/account/position-mode"
curl -s -X PUT -H "$auth" -H 'Content-Type: application/json' \
  "$BASE/api/v1/account/position-mode" -d '{"mode": "hedge"}'
```

Both answer `{"mode": "hedge"}` (or `oneWay`). The mode changes only
while you hold no derivative position and have no live order and no open
trigger on a derivative (those on the spot book do not matter):
otherwise the answer is 409 with `OpenPosition`, `LiveOrder` or
`OpenTrigger` and nothing changes. It counts as an order for the rate
limit, and it stays from run to run.

In hedge mode every order and trigger on a derivative names its leg in
`positionSide`:

| `side` | `"positionSide": "long"` | `"positionSide": "short"` |
|---|---|---|
| `buy` | opens or adds | closes |
| `sell` | closes | opens or adds |

- An order without `positionSide` is 422 `PositionSide`, and so is one
  with it in one way mode or on the spot book.
- A closing order never turns the leg around: one larger than the leg is
  422 `ReduceOnlyWouldIncrease`. For one that stays in the book the limit
  is the leg less your other closing orders there: with a long of 3 and a
  sell of 2 resting, another sell of 2 is refused. `reduceOnly` changes nothing on it, and
  is refused on an order that opens.
- `GET /api/v1/positions` has a row per open leg, each with its own lots,
  entry price, PnL, fees and funding. The orders, fills and triggers of a
  leg carry `positionSide`.
- Margin is on the net of the two legs, so a long and a short of the same
  size need none. `im` and `mm` are on the leg on the side of the net and
  `"0"` on the other. Closing one leg can need margin, because it leaves
  the other uncovered: an account left with a long and a short of the
  same size and no cash, as after a liquidation, is refused with
  `InsufficientCollateral` on both until it deposits. No row carries a liquidation price: the one the web
  shows is its own estimate, for the net position.
- When an instrument expires, `settled` of `GET /api/v1/account` has a row
  per open leg with its `positionSide`, and `cash` is that leg's own
  result: a future's against the leg's entry price. One that expired
  between two runs is settled at the run change as the net position: one
  row with `atRunStart` and no `positionSide`, or none when the long and
  the short are the same size.
- FIX names the leg with `PositionEffect (77)` on the `D`, for an order or
  a trigger: `O` opens and `C` closes, so `54=1` with `77=O` adds to the
  long and `54=1` with `77=C` reduces the short. Its execution reports
  carry `77` too.
- SBE names it in `NewOrder.execInst`: 4 for the long leg, 8 for the
  short, added to 1 (post only) and 2 (reduce only). `PlaceTrigger` has
  `positionSide`: 1 long, 2 short. The reports carry `positionSide`, 0
  when there is no leg. This needs schema version 5.
- A liquidation order names no leg on any protocol: its sell reduces the
  long, its buy the short. WebSocket and REST show the leg left in the
  positions; a FIX or SBE client works it out from the side.
- A FIX order with `77` on a one way account or on spot is refused with
  `PositionSide`, and `77=R` or `77=F` with `Unsupported`. Any other value is
  not in the dictionary: the session answers `Reject (35=3)` with `371=77`
  and `373=5` (`373=6` when it is empty), and there is no order.
- A FIX or SBE order on a derivative that names no leg is refused as
  `Unsupported` in hedge mode. Their spot orders and cancels do not change.

```sh
curl -s -X POST -H "$auth" -H 'Content-Type: application/json' "$BASE/api/v1/orders" \
  -d '{"clOrdId": "501", "symbol": "XYZ-PERP", "side": "sell", "qty": "1",
       "ordType": "market", "positionSide": "short"}' | jq '{outcome, reason, status}'
curl -s -H "$auth" "$BASE/api/v1/positions" \
  | jq '[.positions[] | {positionId, positionSide, lots, upnl, im}]'
```

## Errors

An error without reports is `{"reason": "..."}`: 401 `NotAuthorized`
(no or a bad key), 403 `MissingScope` (an API key without the `trade`
scope), 403 `NotExternal` (a key with no trading account),
404 `Unsupported` (REST order entry is off on this server),
`UnknownPosition` (no such open position), 409
`SessionLimit` (your account's REST session could not open: it has a
slot of its own beside your web, WebSocket, FIX and SBE sessions, so
this is rare; retry), `DuplicateClOrdId`, `RunEnded`, 429
`RateLimited` (the server's REST order rate limit, where cancels may be
exempt, or the edge rate limits of ADR 0020, with `Retry-After`) and 503 `IngressFull` (the venue is busy: retry). Match on the
part of `reason` before a `:`.

On `GET /api/v1/positions`, `/positions/{positionId}`, `/fills`,
`/orders/{orderId}` and `/client-orders/{clOrdId}` a query or path
parameter that is not valid is 400 with `reason` `Unsupported` and two
more fields, `param` (the parameter) and `detail` (what it takes):

```json
{"reason": "Unsupported", "param": "limit", "detail": "1 to 1000"}
```

The order writes (`POST /api/v1/orders`, `DELETE /api/v1/orders`, `PUT`
and `DELETE` of `/orders/{orderId}` and `/client-orders/{clOrdId}`,
`POST /api/v1/triggers`, `DELETE /api/v1/triggers/{clOrdId}`) answer
every 400 as an order answer, `outcome` `rejected` with its `reason`,
and the same `param` and `detail` naming the body field, query
parameter or path id it is about:

- refused by the edge: the WebSocket's reason (`Unsupported`,
  `InvalidClOrdId`, `InvalidQuantity`, `InvalidPrice`,
  `UnknownOrderRef`) and its `edgeReject` in `reports`;
- a request that is not the route's JSON (not JSON, an unknown or
  missing field, a value not of its type, a path id that is not a
  `u64`): `Unsupported`, `reports` empty. `param` is `body` for a body
  that is not a JSON object. The mass cancel (`DELETE /api/v1/orders`)
  also refuses a query parameter it does not know, or one given more
  than once, and cancels nothing: a typo must not cancel more than you
  asked. The other order writes ignore the query.

```json
{"outcome": "rejected", "reason": "Unsupported", "param": "tif",
 "detail": "gtc, ioc or fok", "reports": [{"type": "edgeReject", "...": "..."}]}
{"outcome": "rejected", "reason": "Unsupported", "param": "price",
 "detail": "ticks, a digit string: an integer number of ticks (price / tick), not a decimal price",
 "reports": []}
```

Names are taken in any case: `side`, `ordType`, `tif`, a trigger's
`source` and `op`, the mass cancel's `side` (`IOC` is `ioc`, `atorbelow`
is `atOrBelow`). Prices and levels are integer ticks as digit strings
(`"100000"`, the price divided by the instrument's `tick`), never
decimals: `"100000.5"` is 400 naming `price`.

Match on `reason` and `param`; `detail` is for people.

Reject reasons are PascalCase everywhere in these answers, in the
answer's `reason` and in the reports in `reports` (`ZeroQuantity`,
`UnknownOrder`, a `triggerRejected`'s `UnknownTrigger`). Cancel reasons
are lower camel: an `orderDone`'s `cancelReason` (`requested`,
`massCancel`, `iocRemainder`) and a `triggerCancelled`'s `reason`
(`requested`, `oco`). The WebSocket's `triggerRejected` keeps its lower
camel `reason` (`unknownTrigger`), a published wire.
