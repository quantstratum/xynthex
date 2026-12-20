# Candle history backfill (XM8-24)

Status: implemented (REST, the `instSeq` cut, one second bars at the
edge's REST view);
section 10 records the review's answers.

Inputs:

- the chart's store, `frontend/src/store/candles.ts` (`CandleSeries`, one
  second bars, `BASE_KEPT = 7,200`, `aggregate` to the timeframes
  1 s, 5 s, 15 s, 1 m, 5 m, 15 m);
- the market store's trade path, `frontend/src/store/market.ts` (`case
  'trade'`, `accept` on `instSeq`, dedupe by `tradeId` over the last 200);
- the hub's feed views, `crates/xynthex-gateway/src/feeds.rs` (`FeedView`,
  `release`, which numbers each trade with its `instSeq`);
- the edge's REST view, `crates/xynthex-ws/src/view.rs` (`RestView`, the
  per feed mirror the REST queries read, kept after the seal);
- the REST router and its auth, `crates/xynthex-ws/src/server.rs`;
- gateway.md 13.8 (WS and REST).

## 1. Why

A client builds candles only from the trades it sees live. The 13.8.2
snapshot carries no trades, and `GET /api/v1/trades/{id}` keeps the last
1,000 trades without their time. A client that connects or reloads
mid run sees a chart that starts at its connection, and the chart says
so with a "History" badge. Indicators (EMA, Bollinger, RSI, MACD) need a
warm up the chart cannot give, and the VWAP is of the bars this client
saw, not of the run.

Goal: a client that connects at any point of a run sees the run's whole
candle history on every timeframe, with nothing added to the live path.

## 2. Where the candles are built

In the edge's REST view, per feed, at the release: `RestView` mirrors
each feed's released messages and applies a release whole at its end.
At that point it adds each released trade (with its event time and
`instSeq`) to that feed's candle store (`xynthex_gateway::candles`).

The hub was the first choice; it does not fit, because the hub thread
ends at the seal and a query after it is refused, while the REST view
stays and answers the ended run. The view is fed from the same released
messages, so the cut and the feed isolation are the same.

- **Outside the core.** The store is a view of published trades, like
  the recent trades list. Nothing in the core, the tape, the run files or
  any hash reads it; the seeded hash gate is unchanged by construction.
- **Per feed.** A feed releases trades on its own schedule (a delayed
  feed later than a direct one), so each feed's store holds only what
  that feed has released. A token reads its own feed's candles, as
  `with_view` does for the other market queries; no feed can learn a
  trade early through the history.
- **No replay path.** `xynthex replay` checks hashes and serves nothing,
  so no store is rebuilt from stored outputs. A served run's store starts
  empty with the run.
- **A resubscribe.** If the REST view's queue overflows, it subscribes
  again and starts from a new snapshot; the candle store is carried over,
  but the trades of the dropped messages are missing from it. The queue
  holds 2^20 messages, so this is a fault, not a load case.

## 3. What is kept

One series per instrument of one second bars, the client's own `Candle`
shape, in exact integers. A bar is held as a 72 byte slot:

```rust
struct Slot {
    t: u64,          // the second, simulated ns at its start
    open: u64,       // ticks
    high: u64,
    low: u64,
    close: u64,
    volume: u64,     // lots
    pq: [u64; 2],    // sum of price ticks * qty lots (a u128 in two words)
    trades: u32,
}
```

An answer turns slots into `Bar` (prices `u128`, as `Ticks` on the
wire). A trade priced above `u64::MAX` ticks is not kept and is counted
with the out of order ones (`dropped` in the answer); no instrument
comes near it.

A bar exists only for a second with at least one trade. Trades arrive
in event order per instrument (one sequencer), so a trade either extends
the last bar or opens a new one; the store keeps no out of order path
(a trade older than the last bar is a bug: an assertion in debug
builds, in release counted as `dropped` and left out).

Each series also keeps, at its last folded trade, the instrument's
`instSeq` and the trade id (section 5), and the run totals for the VWAP
(`volume`, `pq` since the run's first trade), which never thin.

The coarser timeframes are not stored: the server aggregates the one
second bars on demand for each answer (section 4). One aggregation
function serves both sides and its result is the client's `aggregate` of
the same bars, which the tests pin.

### 3.1 The bound

Bars are sparse: a bar is stored only for a second with a trade, never
an empty one. They are per simulated second, so the bound depends on the
run's simulated length, not on `k`: a run of `L` simulated seconds keeps
at most `L` bars per instrument whatever its speed (a high `k` shortens
the wall time, not the count).

- The cap per series is the serve setting `gateway.candle_history_s`
  (seconds of history, default 7,200, 1 to 31,536,000, one year;
  deploy.md). Past it the oldest bar goes; the run totals stay whole, so
  the client's VWAP stays run scoped (section 6).
- A slot is 72 bytes. A series is a `VecDeque`, whose capacity grows in
  powers of two: a series of `n` bars holds at most `2n` slots, and a
  full series at the default cap holds 8,192.
- A deployment has one feed (`external_feeds`: one entry), so the edge
  keeps one store; a run with `F` feeds keeps `F`.

For the deployment run (preset `seconds`, B4: 647 books, 1,200 s, one
feed):

| | Bars | Memory |
|---|---|---|
| worst case: every book trades every second | 647 x 1,200 = 776,400 | 56 MB of slots, at most 95 MB with the capacity (647 x 2,048 slots) |
| measured: the seeded run (seed 1), every book traded | 57,828 | 4.2 MB of slots, at most 8.3 MB with the capacity |

The measured figure is the deployment preset run to its end with every
bar read back through the REST answer: 7.4 % of the worst case. Any
run: at most `F x instruments x min(L, candle_history_s)` bars. At the
default cap, 647 books and one feed hold at most 647 x 8,192 slots,
about 382 MB: a run of two hours or more in which every book trades
every second.

## 4. How it is served: REST

`GET /api/v1/candles/{symbol|id}?tf=&from=&to=&limit=` (the instrument by
its symbol or its id; a symbol outlives a run, an id does not), with the same bearer
auth and feed selection as `/api/v1/trades/{id}` (`with_view`), answered
from the token's feed's REST view under its read lock.

- `tf`: one of `1s`, `5s`, `15s`, `1m`, `5m`, `15m`; default `1s`.
- `from`, `to`: simulated ns, bar starts in `[from, to)`; default the
  whole series.
- `limit`: bars per answer, at most 2,000 (default 2,000); the answer is
  the newest `limit` bars of the range.
- Cost bound: an answer reads at most `candle_history_s` one second bars
  of one instrument (the range is found by binary search, then at most
  that many bars are folded into at most `limit` bars), so its cost and
  size are bounded like `trades/{id}`'s. The answer is computed under the
  view's read lock, which the mirror's writer takes once per release; an
  answer holds it for at most that bounded fold (at `1s`, a copy of the
  page only). A request out of range (`tf` unknown, `limit` 0 or above
  2,000, `from >= to`, a figure that is not a number) is a 400
  `Unsupported` naming the parameter in `param`, with what it takes in
  `detail` (for `tf`, the supported timeframes).
- Past the window, a coarse bucket the window cut into (its first
  seconds dropped) is not answered: its open, volume and trades would be
  partial.
- Answer:

```json
{
  "instrument": 42, "tf": "1m",
  "bars": [{"t": "…", "open": "…", "high": "…", "low": "…", "close": "…",
            "volume": "…", "pq": "…", "trades": 7}],
  "older": true,
  "instSeq": "…", "tradeId": "…",
  "sinceT": "…", "totalVolume": "…", "totalPq": "…",
  "viewSeq": "…", "complete": true, "dropped": "0", "runId": "…",
  "feedSeq": "…", "releaseT": "…"
}
```

  Prices in ticks and quantities in lots, as on the WS `trade`, decimal
  strings for the 64 and 128 bit figures. `older` says bars before the
  first one exist: the client asks again with `to` set to that bar's
  start. `instSeq` and `tradeId` are the cut (section 5); `totalVolume`
  and `totalPq` are the series' totals at the cut, from `sinceT`, the
  time of its first trade (within a run, the run's). `viewSeq` is the
  REST view's own `instSeq` of the instrument (section 5). `complete` is
  false once the view subscribed again after an overflow (section 2):
  the trades of the dropped messages are missing. `dropped` counts the
  trades the store left out (section 3). `runId` is the run the answer
  is of.

Why REST, not a WS backfill on subscribe:

- nothing is added to the live WS path or its queues: a backfill of
  hundreds of thousands of bars on subscribe would sit in the
  subscriber's outbound queue ahead of live data, and a slow link would
  hit the slow consumer rule (8.3);
- paging and a payload cap are natural (`limit`, `to`), so a late
  joiner on a slow link gets the visible window first and older pages
  after;
- the client asks per instrument and timeframe, only for the chart it
  shows, instead of the server pushing every instrument's history;
- auth, feed selection and caching are the existing REST ones.

Page size: 2,000 bars of the JSON above are about 260 KB uncompressed,
about 50 KB with the nginx gzip already on for JSON. A chart at 1 m over
a 20 minute run needs one page.

## 5. Merging with live trades

The answer carries its cut: the instrument's `instSeq` and the id of the
last trade folded into the bars. Every live `trade` carries `instSeq`.
The counter counts every message of the instrument (book deltas,
trades, marks, funding), so trades are not contiguous in it, and the cut
is normally below the snapshot's `instSeq` even when nothing is
missing.

The client:

1. subscribes to the market stream as today and keeps every live trade
   in the series (the live path is unchanged);
2. asks for the history; on the answer, drops from its own series every
   trade with `instSeq <= cut` (they are in the history), and puts the
   history's bars before its own;
3. for the one bar both may hold (the second that contains the cut),
   merges: the history's part of that second up to the cut, then the
   live trades after it.

To make step 2 exact the client keeps, for the instrument a chart shows,
the live trades it folded since the snapshot (their `instSeq`, `t`,
price, qty), only until its first history answer; then it rebuilds its
series as the history plus the live trades past the cut. That list is
capped at 10,000 trades and dropped, with the load, when the chart goes;
instruments no chart shows keep none. On a reconnect (a new
subscription, a gap) the same happens again: the bars stay shown, the
live trades are kept from the new snapshot on, and the next history
answer replaces the bars.

The cut is usually ahead of the client's stream: the REST view answers
at its latest release, and the client's live queue may still hold trades
released before it. So after the answer the client also drops every
live trade that arrives with `instSeq <= cut`, until one passes it.

No trade is counted twice (an `instSeq` is at or before the cut, or
after it, never both) and none is lost if the REST view has applied the
client's snapshot release: the history holds every trade up to the
cut, and the live trades kept hold every trade after the snapshot. The
REST view is a separate subscriber and may lag the client's stream, so
the answer also carries `viewSeq`, the view's own `instSeq` of the
instrument. A page with `viewSeq` below the snapshot's `instSeq` would
leave the trades between in neither; the client refuses it and asks
again after a short wait.

## 6. The client

- On each snapshot of the chart's instrument (connect, reconnect, a
  switch to it): ask for the newest page of one second bars, draw it,
  then ask for older pages until `older` is false or the chart's kept
  window (`BASE_KEPT` one second bars) is full; each page is drawn as it
  comes. Going back to an instrument whose history is merged asks
  nothing.
- A failed read is tried again with a backoff from 0.5 s doubling to
  10 s, for as long as the series' generation is current. An unknown
  instrument (404: a listing the REST view has not applied yet) is tried
  5 more times; then the chart says "History unavailable" and shows the
  live trades. While the first page loads it says "Loading history".
- Seconds with no trade are filled as the chart fills them today, the
  same way for the history's bars and the live ones: the server sends
  only seconds with trades, and the client's drawing is unchanged.
- The one second history feeds the base `CandleSeries` (the live edge,
  the run's totals and the `1s` chart). A coarser timeframe the chart
  shows (`5s` to `1d`) has a `CandleSeries` of its own, of bars that
  wide, read at that `tf` from the server with the same rules: its first
  page merged at its own cut with the live trades kept since its start
  (the instrument's `instSeq` when it was made, or the snapshot's; a page
  from a view behind it is asked again), older pages read on their own
  up to `FRAME_AUTO` (500) bars, then one page each time the chart is
  scrolled back to its oldest bars, up to `FRAME_KEPT` (10,000) bars.
  So its history reaches back across earlier runs as far as the history
  store holds, not only the two hours of one second bars kept. Every
  series of the instrument takes the same live trades and starts a new
  generation on each snapshot; until a timeframe's first page merges,
  the client's `aggregate` of the one second bars stands in for it. A
  series once read is kept while the instrument is, so going back to its
  timeframe asks nothing.
- The indicators recompute over the bars held, which now start at the
  run's start (or the kept window): EMA, Bollinger, RSI and MACD are warm
  from the first visible bar of a late joiner.
- VWAP is run scoped: its sums start at the run totals less the bars
  held (the trades before them: older pages not loaded yet, or trimmed),
  then add each bar. The tooltip says "VWAP of the run".
- The "History" badge and its "Needs backend" title go.

## 7. Documentation and tests

- gateway.md 13.8.3: the `candles` query; 13.8.2: the snapshot still
  carries no trades, and where the history comes from; the CHANGELOG.
- Rust (xynthex-ws): the candles fill at the release end, and the store
  outlives its view (the resubscribe carry over, with `complete` false).
- Rust (xynthex-cli): `gateway.candle_history_s` bounds.
- Rust (xynthex-gateway): aggregation of trades into one second bars,
  bar boundaries (a trade at the last ns of a second, the first ns of the
  next), the coarser timeframes against a fold of the trades, the cap and
  the run totals past it, the cut fields, per feed isolation (a delayed
  feed's store does not hold an unreleased trade, against the edge
  below), and a reconnect mid bar.
- Rust (xynthex-scenarios, against the edge): `/api/v1/candles` auth
  (401 without a token), paging with `to`, and a late connection that
  reads the bars of trades before it connected; per feed isolation (a
  feed 3 s behind holds no trade it has not released); the 400 matrix.
- Frontend: the merge at the cut (no double count, no hole, the shared
  bar), the paging, a reconnect mid bar, indicator continuity (the
  indicators over history plus live equal those over the same trades
  live), the run scoped VWAP, a page from a lagging view refused, the
  retries and the unavailable state, a restart during a load, the live
  trades kept only while charted, and the chart asking for the history.
- e2e: a second market client that connects mid run merges the history
  and, at the same `instSeq`, holds the bars of the client that saw
  every trade live.

## 8. Beyond one run

The store lives within a run, but nothing in its shapes is tied to one,
so a later persistent history (bars on disk, served across segments of
a continuous market) keeps the same API:

- a bar is keyed by its instrument and its start in simulated ns, never
  by an offset into the run;
- `from` and `to` are simulated ns; `older` and `to` page across
  whatever the store holds;
- the cut is per instrument (`instSeq`, `tradeId`), not per run;
- the path takes the symbol as well as the id, so a client can key its
  chart by symbol;
- the totals carry `sinceT`, the start they are taken from, instead of
  being named for the run.

## 9. Not changed

The core, the tape, the run files, the hashes (the seeded gate is
checked anyway), the WS market protocol, `trades_kept` and the recent
trades query.

## 10. The review's answers

1. **The cap.** A serve setting, `gateway.candle_history_s`, default
   7,200, at least 1, documented in deploy.md (section 3.1).
2. **Coarser timeframes.** Not cached: each answer aggregates its range
   of at most `candle_history_s` one second bars; revisited only if a
   bench says otherwise.
