# The history store (XM9-M1b)

Status: implemented (XM9-M1b). It merges after XM9-M1a (the carried
start): without it every run goes back in time and starts a new segment
of the store (section 3.4).

Inputs:

- the candle history of one run, `docs/design/candle-history.md`
  (XM8-24): one second bars per instrument in the edge's REST view, the
  `instSeq` cut, `GET /api/v1/candles/{symbol|id}`;
- the released market data, `crates/xynthex-gateway/src/feeds.rs`
  (`MdMessage`) and the edge's REST view, `crates/xynthex-ws/src/view.rs`;
- the run directory: `inputs.xt`, `outputs.xt`, the manifest
  (`crates/xynthex-tape`), and the replay helpers of
  `crates/xynthex-scenarios/src/rfull.rs`;
- soft continuity (XM9-M1a, in parallel): `start` and `s0` in the serve
  config and the carry of the final `t` and index from one run to the
  next, so consecutive runs make one timeline.

## 1. Why

A run keeps its candles in memory (XM8-24) and forgets them when the
next run starts. With soft continuity each run continues the last one's
time and index, so the market reads as one continuing venue, but a
client still sees only the current run's chart. The history store keeps
the market's history on disk across runs: candles at 1 s, 1 m, 1 h and
1 d, the index, funding, settlements and the instruments ever listed,
keyed by symbol and absolute simulated time.

Out of scope here: raw trades with time, marks, per account history
(fills, equity, statements), the world and segment tables. They come
with later milestones; the schema leaves room for them.

## 2. Where it is fed

A new crate, `xynthex-history`, outside the core and every hash. It
depends only on `rusqlite` with the bundled SQLite, `rust_decimal` and
`thiserror`: its records are its own, built by the edge from the
released messages. Nothing below the edges depends on it, nor on
SQLite (the dependency test's rule).

The store is fed from one feed's released messages: the **history
feed**, a serve setting (`history.feed`, default the first declared
external feed; a deployment has one). The edge's REST view of that feed
already sees every release whole at its end (XM8-24 section 2); at that
point it hands the release's history events to the store's writer:

- each trade (symbol, event `t`, price, qty, `instSeq`, trade id);
- each definition and status change (the instruments table);
- each index value, funding record and settlement price.

The REST view outlives the seal, so the last release of a run is
written too. Nothing is added to the hub or the live WS path.

**The writer never blocks the view.** It is a thread of its own, fed
through a bounded channel (`history.queue`, default 65,536 releases).
On a full channel the view drops the release and counts it; the writer
then records a gap (section 8). A dropped release loses its trades from
the store until a rebuild (section 9).

Why the edge's view, not the hub: the hub thread ends at the seal and
is per run; the REST view is the one place that already folds released
trades into bars, at a release boundary, after the seal included.

Why one feed: market history is the same for every account. The store
follows the **history feed's release schedule**: a row is written when
that feed releases it. A client of another feed reads the store only
where its own feed has released (section 6), so no feed learns a trade
early, whichever feed is the faster.

## 3. Storage

SQLite in WAL mode, one file: `history.db` in the runs directory
(`history.path`, default `<runs_dir>/history.db`). One writer
connection on the writer thread; read connections for REST on the
edge's blocking pool. SQLite gives range queries, retention deletes and
crash safety (a killed process leaves the last committed transaction)
without a format of our own.

Settings: `journal_mode=WAL`, `synchronous=NORMAL` (a power loss may
lose the last commits, never corrupt the file; the store is derived and
rebuildable), `busy_timeout` 5 s for the writer and the readers
(`history.busy_ms`), a checkpoint every 1,000 pages (the default).

### 3.1 Schema

Integers are exact: prices in ticks, quantities in lots, `pq` as a
decimal string (it can pass 2^63), times in simulated ns. Decimal
values of the index and funding are decimal strings, as on the wire.

```sql
instruments(
  symbol TEXT, kind TEXT, underlying TEXT, quote TEXT,
  expiry INTEGER, strike TEXT, put_call TEXT, tick TEXT, lot TEXT,
  contract_size TEXT, settlement TEXT, min_qty INTEGER, max_qty INTEGER,
  fee_schedule INTEGER, listing_time INTEGER, settlement_window INTEGER,
  listed_t INTEGER, status TEXT, status_t INTEGER, last_id INTEGER,
  seg INTEGER, PRIMARY KEY (symbol, seg)) WITHOUT ROWID
bars(symbol TEXT, tf INTEGER, t INTEGER, open INTEGER, high INTEGER,
  low INTEGER, close INTEGER, volume INTEGER, pq TEXT, trades INTEGER,
  seg INTEGER, PRIMARY KEY (symbol, tf, t, seg)) WITHOUT ROWID
index_bars(tf INTEGER, t INTEGER, open TEXT, high TEXT, low TEXT,
  close TEXT, seg INTEGER, PRIMARY KEY (tf, t, seg)) WITHOUT ROWID
funding(symbol TEXT, t INTEGER, rate TEXT, premium TEXT, interest TEXT,
  mark TEXT, seg INTEGER, PRIMARY KEY (symbol, t, seg)) WITHOUT ROWID
settlements(expiry INTEGER, t INTEGER, price TEXT, seg INTEGER,
  PRIMARY KEY (expiry, seg)) WITHOUT ROWID
gaps(t_from INTEGER, t_to INTEGER, reason TEXT, releases INTEGER,
  seg INTEGER)
segments(seg INTEGER PRIMARY KEY, start_t INTEGER, cut INTEGER,
  end_t INTEGER)
meta(key TEXT PRIMARY KEY, value TEXT)
```

`tf` is in seconds: 1, 60, 3,600, 86,400. The schema version is 2
(segments); a file of version 1 is refused at open, before any write,
and rebuilt into a new file (deploy.md). `meta` holds the schema
version, the last written trade `t` and the run id of the last write.
Prices in ticks are `u64` in the bars, as XM8-24's slots; a trade above
it is counted and left out, as there.

A symbol listed again in a later run with the same tick and lot keeps
its rows. A symbol listed again with another tick or lot would make its
old bars mean other prices: its bars are deleted and a gap recorded
(not expected: the scenarios list a symbol with the same spec).

### 3.2 Rollup

The writer holds the open bar of each symbol at each timeframe in
memory. A trade folds into the 1 s bar; when a second closes (a trade
of a later second, or the end of a release past it) the 1 s bar is
written and folded into the open 1 m bar, and so on up to 1 d. Open
bars are written too, at each commit, so a read sees the current minute
or day so far; a closed bar is final. The fold is XM8-24's (open the
first, close the last, high and low, sums of volume, `pq` and trades),
so the store's 1 m bar equals the fold of its 1 s bars and the edge's
on demand 1 m.

Index bars fold the index values the same way at the same timeframes.

### 3.3 Commits and write cost

The writer commits one transaction per 250 ms of wall time or 1,000
releases, whichever comes first, with prepared statements. A paced run
releases about 10 times a simulated second (the feed latency), so a
commit holds a few releases' rows.

Rows per simulated second: one 1 s bar per symbol that traded in it,
plus the open 1 m, 1 h and 1 d bars of those symbols rewritten at
commit, plus the index (at most one value per second per timeframe).
The LIQUID profile (XM8-26) trades the perpetual about 4 times a
second; the deployment's B4 market trades a few dozen symbols a second.
The cost is measured on the bench host and recorded here:

- a bench that feeds the writer the trades of a seeded LIQUID run at
  its rate and reports the writer's CPU per simulated second and the
  bytes on disk per simulated hour;
- the worst case: every one of 647 symbols trading every second.

The acceptance bound: the writer's CPU stays under 5 % of one core at
the deployment's rate, and the channel never fills at 10 times it.

Measured on the bench host (`crates/xynthex-history/tests/bench.rs`, release
build, 10 releases and a commit every 3 releases per simulated second,
as at k = 1; the time includes building the events):

| Load | CPU per sim s | Share of a core at k = 1 | Disk per sim h | Keeps up at |
|---|---|---|---|---|
| LIQUID: 1 symbol, 4 trades/s, 6 h | 506 us | 0.051 % | 0.3 MB | 1,978x |
| B4 like: 40 symbols, 1 trade/s, 2 h | 2.8 ms | 0.28 % | 6.2 MB | 357x |
| Worst: 647 symbols, 1 trade/s, 1 h | 29.1 ms | 2.9 % | 101.7 MB | 34x |

Measured at a load average of 3.1 on the bench host (it is shared:
other builds ran), so the figures are upper bounds; the CPU includes
the segment column and its subquery on every write.

Both bounds hold, also in the worst case (2.9 % of the 5 % bound). The
channel (65,536 releases) holds 6,553 simulated seconds at k = 1, so
only a stalled disk fills it. Disk is the cost to watch: at the worst
case the 30 days of 1 s bars are about 83 GB; at the B4 like rate about
4.3 GB.

### 3.4 Segments: time going back keeps the history

A run that starts before the store's end (section 4) never deletes
what the store holds. It starts a new **segment**: the timeline from
its start. Every row carries the segment it was written in (`seg`);
`segments` holds each one's `start_t` and its `cut`, the earliest start
of a later segment (open for the current one). Opening a segment is
cheap: one update of `segments`, then the coarse bars that straddle the
start (the start's minute, hour and day) are folded again, into the
new segment, from the finer rows the lineage holds before the start,
one small fold a symbol. Nothing else is read or written, so the
writer waits for no work proportional to the overlap.

Reads see the **lineage** by default: the current segment, and of each
earlier one the rows whose bucket ends at or before its cut
(`t + tf <= cut`; funding and settlements before it; its gaps clipped
there). A bucket that straddles a cut is never read from the old
segment: the new one holds it, folded from the old segment's finer
rows before the cut and the new trades after it. So each bucket has
exactly one row in the lineage, and a chain of restarts reads the same
way (a segment's cut is the earliest later start). The finest level is
the second: when a start is not on a whole second, the old timeline's
trades of the start's second are not in the lineage.

The abandoned rows stay: `?segment=<n>` on the candles and index routes
reads one earlier segment as written, its abandoned timeline included
(only a segment before the current one, all of whose rows earlier runs
released; 400 otherwise, 404 for a symbol the segment does not hold).
Such a read is bounded to the segment's extent (`segments.start_t`'s
day to `end_t`, its last event), so it scans no other segment's rows
outside it. Retention ages every segment's rows alike. A `restart` gap
at the start, a point, marks the discontinuity in the lineage: not
missing data, the new segment's rows follow it.

The fold reads only finer rows. When retention may already have aged
those of the straddling bucket (a start older than a 1 s or 1 m
retention age), the folded bar lacks their trades, and a `retained`
gap over `[the bucket's start, s)` says so.

`instruments` is per segment too (`PRIMARY KEY (symbol, seg)`): a
listing is written in the current segment, and a status change on the
symbol's row of the current segment (copied from its newest listing the
lineage shows when the segment has none yet). A read takes, per symbol,
the newest listing the lineage shows (`listed_t < cut`); a status its
segment's cut hides (a later timeline's) reads as `Active` at the
listing. Funding and settlements carry `seg` and are written only: no
route reads them yet; a route that does reads them with the rule above
(`t < cut`).

### 3.5 Accounts' fills, cash rows and runs (ADR 0026 addendum)

Accounts carry their balance and positions across runs (ADR 0026), but
an account's report store holds its current run only. The store keeps,
beside the market rows:

- `runs(n, run_id, status, start_wall, end_wall, start_t, end_t)`: one
  row per run, `n` its order of arrival (the `before` cursor of
  `GET /api/v1/runs`). `serve` marks it `running` before the hub starts
  and `ended` after the hub joined (every fill written); a run still
  `running` when another starts (a kill, a failure) becomes
  `interrupted`.
- `fills(account, run_id, seq, idx, acct_seq, t, kind, symbol, side,
  liquidity, price, qty, fee, realised, report)`, unique on
  `(account, run_id, seq, idx)` (the `execId`), indexed on
  `(account, run_id, acct_seq)` for the pages: each fill (`kind`
  `fill`) and auto-deleveraging close (`adlClose`) of an external
  account, with its realised PnL (the ledger's own position functions,
  ECON 10.3) and `report`, the frame `GET /api/v1/fills` served, so an
  earlier run's page is the page that run gave.
- `cash(account, run_id, seq, idx, kind, symbol, t, lots, price,
  amount, position_side)`: each funding payment (`funding`), settlement
  at expiry (`settlement`) and carried position settled at the run change
  (`carrySettled`). `position_side` is `long` or `short` for a leg of a
  hedged account settled at its expiry, a row per open leg (ADR 0028),
  and empty for a net amount; it is part of the unique key. A file
  written before the column has its table copied into the new one when the
  writer opens it, with no new schema version: an earlier build reads and
  writes either.
- `account_runs(account, run_id, latest, pruned)`: an account's last
  fill `acct_seq` of a run (a page's `latest`) and how far retention cut
  that run (a page's `oldest`).

The hub follows every committed output into its account log
(`xynthex_gateway::account_log`) after the report stores took it, and
hands the rows of each input to the writer's channel with a `try_send`
(a full channel drops and counts them, `accountDropped` in the status):
the same bounded path as the releases, outside the core, so no replay,
manifest or hash changes. The tables are created with `CREATE TABLE IF
NOT EXISTS` at open, so a file of schema version 2 written before them
takes them without a new version. Retention (section 5) keeps the
newest `account_rows` fill rows and cash rows of each account (100,000
each by default), checked at a commit once an account wrote a sixteenth
of the cap since its last check. A rebuild (section 9) does not
recreate them: a fill's report (its `clOrdId`, `session`, `acctSeq` and
order state) is the edge's routing of the run, not in its tapes.

## 4. Run boundaries

With soft continuity, a run starts at the last one's final `t`, so its
rows follow the store's. The writer keys nothing by run: a symbol's
bar at `t` is the same row whichever run wrote it. The open bars at a
run's end are written; the next run's first trade of the same second
or minute folds into them, so a minute that spans two runs is one bar.

**Time going back.** Without continuity (a deployment before M1a, a
reset, a missing or refused carry that falls back to the configured
start, a run replayed after a crash, a test) a run can start before the
store's last `t`. Two timelines must not mix in one bar, and the old
one must not be lost: at the first release of such a run the writer
writes the earlier run's open bars and starts a new segment (section
3.4). Nothing is deleted. The lineage then reads the old timeline up to
the new start and the new one after it; the old one's later part stays
readable by its segment.

**The restart guard.** Time going back is expected once (the first run
after a reset), not run after run: that is a deployment without the
carried start (M1a), and the store then never holds more than one run.
The writer counts restarts in a row (`meta`, so across serves); at
`history.restart_warn` (default 3) it logs loudly on every further one
and the status reports `history.state: "warning"` with the streak. A
run that continues the store resets the count.

**The cut after a restart (decision 9 of the plan).** The store holds
history; the current run's REST view holds the live tail (XM8-24) with
its `instSeq` cut. A candles answer reads the store for bar starts
before the current run's first second and the REST view from it
(section 6). So the cut stays XM8-24's (`instSeq` and `tradeId` within
the run); across runs no cut is needed, because the store's part ends
where the run starts. A client's merge is unchanged.

## 5. Retention

Hourly in simulated time, on event time: at the first event an hour
past the last pass's instant (kept in `meta` as `retention_at`, so a
new serve does not run a pass at once; a rebuild sees the same event
times, so it passes at the same instants). A run that goes back sets
`retention_at` to its start: the next pass is an hour of the new
timeline away. Each symbol's rows are deleted on a range of the key
(`symbol`, `tf`, `t` before the cut), in batches of 1,000 rows, every
segment's alike. Retention runs on the writer's thread and connection,
after a commit: a step is one transaction of at most 5,000 rows that
stops after the batch passing 200 ms.
The walk over `instruments` resumes from the last symbol a step
finished (a page of 1,000 symbols at a time), so a long table is walked
once a pass, and the rest of the pass goes on after the next commits:
the writer writes between steps and never waits for a whole pass
(readers are never blocked: WAL). A symbol's kind and expiry are its
newest listing's:

| Data | Linear (spot, perpetual, futures) | Options |
|---|---|---|
| 1 s bars | 30 days | 3 days |
| 1 m bars | forever | until expiry plus 90 days |
| 1 h, 1 d bars | forever | forever |
| index bars | as the linear bars | |
| funding, settlements, instruments | forever | forever |

Ages are in simulated time, from the pass's instant. All are settings
(`history.retention.*`). The 1 s bars dominate: about 40 bytes a row
on disk (the steady state bench below). Bars of a symbol the store no
longer lists count as linear.

At the worst case (647 symbols, 30 days of 1 s bars, an 83 GB file;
`tests/bench.rs`, `retention_cost`, at load 1.2) a pass over an hour of
1 s bars (3,801 rows a symbol) takes 0.62 s in 247 steps; the longest
step is 68 ms. A release written between steps waits at most 1.0 s
(1.2 s in an earlier run): the slow releases come in runs of about six,
about every 60 releases, while the pass's deletes are in the WAL. The
engine never waits on it: it hands each release over with `try_send`
(at most 0.026 ms at the cold open), so a slow release only lengthens
the writer's backlog in its queue of 65,536 releases, which it catches
up at 34x real time. The bench bounds the wait at 2 s. A cold open at
this size leaves the writer at most 94 releases (10.2 s) behind, none
dropped. Going back an hour opens a segment in under 0.5 s and deletes
nothing.

## 6. The API

All under the existing bearer auth and feed selection. Store reads run
on the blocking pool with their own read connection, never under the
REST view's lock.

- `GET /api/v1/candles/{symbol|id}?tf=&from=&to=&limit=`: XM8-24's
  endpoint and answer. `tf` adds `1h`, `4h` and `1d`. The answer's bars
  are, oldest first, the store's bars with `t` before the current run's
  first second, then the REST view's bars from it (the view folds `1h`,
  `4h` and `1d` from its 1 s bars as the others). The run's part
  keeps XM8-24's cut; `older` pages into the store. A symbol no longer
  listed (expired, or from an earlier run) is answered from the store.
  The store's part ends where the run starts, before any feed's first
  release of the run, so it is the same for every feed. The bucket that
  holds the run's start takes the store's trades of its first part: the
  coarse rows wholly before the start, then the finer ones (1 h, 1 m,
  1 s), so a minute or hour that spans two runs is one bar. The finest
  stored level is the second: when the start is not on a whole second,
  the earlier run's trades of the start's second are left out (a run
  ends on a whole second, so this does not happen in practice).
  When the REST view's window trimmed the run's first seconds (a run
  longer than `candle_history_s`), the store also answers the run's own
  buckets before the view's first whole one: they are older than any bar
  the view holds, so every feed has released them.
  A symbol the run does not list is answered from the store alone, up
  to the latest event time the requesting feed released (its view's
  newest applied event: a feed releases in event order); `instrument`
  is then null and `symbol` names it.
- `GET /api/v1/index?tf=&from=&to=&limit=`: index bars from the store,
  the same paging, up to the latest event time the requesting feed
  released (whole buckets), so a slower feed sees no later value even
  when the history feed is the faster.
- `GET /api/v1/instruments?status=all`: the run's list as before, and
  `past`: every symbol the store holds that the run does not, with its
  listing and last status; a listing of the current run the requesting
  feed has not released is left out, and a status change it has not
  released is null.
- `GET /api/v1/status`: `history` with `state` (`ok`, `warning`,
  `failed`), `written`, `dropped`, `skipped`, `restartStreak` and
  `failed` (the error).

Answers add `gaps` (the store's gaps overlapping the bars answered) and
`runStart`. 404 for a symbol neither the run nor the store knows; 503
`Unsupported:history` when a store read fails or the store did not
open (`serve` logs it and runs without the store).

## 7. The client

- The chart is keyed by symbol, not `${runId}:${id}`; on a new run it
  keeps its bars and resumes: the new run's first snapshot starts a new
  generation (XM8-24), whose history answer now holds the earlier runs'
  bars too.
- Older pages come from the store through the same `older` paging, so a
  client in run 3 sees runs 1 and 2.
- The run's figures stay the run's: the VWAP and the header's change
  count only the bars from the run's first trade (`sinceT`), never an
  earlier run's bars that a history page brings.
- The rest of the client still resets on a new run (M7 changes that).

## 8. Failure

- **A full channel**: the view drops the release and notes its release
  instant; the writer records a gap where the drops were (from the last
  written release to the last dropped one, reason `overflow`, the
  count) once it reaches a release after them, or at its close. Answers
  carry the gaps in their range.
- **A killed serve**: SQLite's WAL keeps every committed transaction;
  the open bars of the last 250 ms are lost and the next run's writer
  starts from the store's last `t` (no repair: the lost trades are a
  gap recorded at open, reason `crash`, from `meta`'s last `t`).
- **A full disk or an IO error**: the writer stops writing, logs the
  error and reports it in the status (`history.state: "failed"`); the
  run goes on.
- **A damaged file at open**: SQLite reports the file corrupt or not a
  database, or `quick_check` fails (it runs only when the store was not
  closed cleanly, so a clean start never reads the whole file). The
  file is renamed `history.db.corrupt-<unix seconds>` (with `-<n>` if
  that name is taken), its `-wal` and `-shm` with it, never deleted, and
  a new one created; a rebuild restores it.
- **Any other error at open** (a lock another process holds past the
  busy timeout, an IO error, a full disk, a bad path): the file is left
  as it is; the run goes on without the store, the status reports
  `history.state: "failed"` with the error and the routes answer 503. A
  file of another schema version is refused before anything is written
  to it, never discarded.
- **The end of a run**: the edge waits (at most 2 s) for the history
  feed's view to apply the run's `Sealed`, so every release reached the
  channel; if it did not, a `shutdown` gap from the store's end to the
  run's end is recorded. Then the writer writes what the channel holds,
  records the drops not yet placed, commits and marks the store clean;
  the edge waits at most 2 s for it, so a hung disk does not hang the
  end of the run.
- **A resubscribe of the history feed's REST view** (its queue dropped
  as a slow consumer, or closed): the releases between the last one the
  old view applied and the new snapshot never reach the writer. The new
  view sends a `resubscribe` gap over them and lists every instrument of
  the snapshot again with its status (an upsert), so a listing released
  meanwhile is not missing.
- **A writer that panics** stops like one that fails: the status says
  `failed` with the panic's message.
- **A run that starts more than a minute after the store's end** (a
  start after an expiry): a `skipped` gap from the store's end to it;
  nothing was simulated there.
- **Time going back** (section 4) deletes nothing: the abandoned
  timeline's rows, gaps and listings stay in their segment, and the
  lineage reads them up to the new start (a listing from before it, a
  gap clipped at it). The earlier run's open bars are written first. A
  crash gap found at the same open is recorded first, in the old
  segment, so it is clipped too.

## 9. Rebuild

`xynthex history rebuild [--force] [--feed <id>] <history.db>
<run-dir>...` replays each sealed run's `inputs.xt` (with its
manifest's configuration) in run order through the history feed's
`FeedView` (`--feed`, default the run's first external feed) and the
edge's `RestView`, the live path's own code, into the same writer,
which waits instead of dropping. Bars are by event time, not release
time, so a rebuilt store equals the live one wherever the live writer
dropped nothing (the rebuild test compares every table but `meta` row
by row, across a run that goes back in time too). Retention passes on
event time at the instant of the event that triggered it
(`retention_at`), which the rebuild shares with the live writer; with
the serve's retention (`--config <serve.json>`, its
`history.retention`; the defaults otherwise) the rebuild ages the same
rows. Only a step's split differs (a step's time bound), not what a
pass deletes.

A store that holds rows is refused unless `--force`: a run replayed
into it reads as time going back and starts a segment over the store's
history, which then holds both. The procedure (deploy.md) is a rebuild into a new file
from every kept run, with serve stopped, then a swap.

## 10. Tests

- Rust (`crates/xynthex-history/tests/store.rs`): every timeframe
  (1 s to 1 d) against a fold of the trades, across two runs that
  continue; a reopened store continues its open bar; a store not closed
  records a crash gap (the kill -9 case: committed rows stay readable);
  time going back starts a segment that keeps the old timeline whole,
  refolds the straddling minute and warns at the third restart in a
  row; a run an hour before the store's end loses no bar, reads one bar
  a bucket and opens its segment in under 250 ms; retention per kind and
  timeframe, and `retention_at` kept across a reopen; a full channel as
  gaps where the drops were, those after the last release at the close;
  a symbol relisted with another tick; index bars and paging; the
  partial bucket; a damaged file set aside with its `-wal` and `-shm`;
  a lock held, a bad path and another schema version leave the file
  untouched; a restart writes the open bars first and clips the crash
  gap; chains of restarts (further back, inside the last timeline, the
  same start again, on an hour and on a minute boundary) read one bar a
  bucket at every level and one index bar a bucket, each abandoned
  timeline whole in its segment; retention follows the new timeline
  after a run goes back; a pass over 3,000 instruments resumes where
  its last step stopped; a file of the first schema is refused
  untouched; a fold over aged rows records a `retained` gap; listings
  and statuses follow the lineage; a resubscribe is a gap, and a run
  that starts at the store's end opens no segment.
- Rust against `serve` (`crates/xynthex-cli/tests/history.rs`): two
  runs, the second continuing the first, write one store with no gap;
  a rebuild from both run directories equals the live store row by row;
  a third run that goes back starts a segment with a restart gap,
  and a rebuild of all three equals the live store; a rebuild into a
  store that holds rows is refused.
- Rust against the edge (`crates/xynthex-scenarios/tests/ws_edge.rs`):
  a second run reads the first's bars from the store before its start,
  the coarse timeframes fold both, a view that trimmed its window is
  completed from the store, an earlier run's symbol is in `past` and
  answered from the store, an unknown one is 404, and a feed 3 s behind
  the history feed gets no index value it has not released; a store
  that did not open answers 503 and reports `failed`; `?segment=` reads
  an earlier segment (200), refuses the current, a later or a bad one
  (400), answers 404 for a symbol the segment lacks and 503 without a
  store.; the history feed's REST view dropped mid run and let back a
  simulated day later records one `resubscribe` gap over the outage, and
  every instrument listed in it is in the store.
- Frontend: the chart is keyed by symbol and survives a new run; the
  change and the VWAP stay the run's over a page that holds two runs.
- The seeded hash gate is unchanged (the store is outside the core).

Open items, not covered by a test yet: a rebuild with a retention other
than the default (`--config`) compared with the live store; a run whose
last release comes after its last taped input (the carried start's
boundary, XM9-M1a).
- The write cost bench of section 3.3 and the retention bench of
  section 5.

## 11. Not changed

The core, the tapes, the manifests, every hash, the live WS path, the
hub. A serve without the `history` block writes no store and answers as
XM8-24 (`/api/v1/index` is then 503). The deployment preset is not
changed here: enabling the store there is a separate step.
