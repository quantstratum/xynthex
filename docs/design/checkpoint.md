# The core checkpoint (XM9 M2)

Status: implemented in XM9 M2. Part of the continuous market (XM9): a
world is a chain of segments, and each segment starts from the state the
previous one ended in. This document describes that state on disk,
`checkpoint.xc`, how a venue is restored from it, and the tables that had
to be bounded for a world that does not end.

Code: `crates/xynthex-core/src/checkpoint/` (format, codec),
`crates/xynthex-core/src/venue_checkpoint.rs` (`Venue::checkpoint`,
`Venue::restore`), `crates/xynthex-scenarios/src/rfull.rs`
(`restore_venue`, `replay_split`).

## 1. What is encoded

The core state falls in three classes:

- **A**, encoded: everything an output can depend on later.
- **B**, rebuilt: caches, empty after a restore and rebuilt at their first
  use (the incremental scenario records, the M2 aggregates, the valuation
  records, the dense scenario table, the ledger's memo).
- **C**, configuration: built from the run's configuration exactly as the
  genesis venue was (margin and reference parameters, publication
  decimals, the accounts, the grid parameters, the liquidation and ADL
  parameters, the trigger cascade cap, the run's trade namespace).

Class A, by component:

| Component | Fields |
|---|---|
| Venue | `applied`, `fundamental`, `marks`, `in_liquidation`, `liquidation_orders`, `earmarks`, `bankrupt` (schema 4); `due` must be empty |
| Grid | the `GridState`: grid, chains, refresh series, `t0` |
| Sessions | external accounts (checked against the configuration), every session entry (the `SessionId` counter), open counts |
| Triggers | the table's own encoding (`Triggers::to_bytes`) |
| Orders | live orders, client ids in use, the last `OrderId`, the last `TradeId` |
| Router | per slot: spec, status, collar, STP mode, released or not |
| Books | per live book: its resting orders in priority order |
| Ledger | slots, balances, instruments with fee schedules, open and closed positions, settlements, settlement prices, the applied watermark |
| Reference | index, stale count, fixings, spot, futures and perpetual basis state, future marks, options, the last mark event's forwards and volatility records, strike volatilities, book sigmas |
| Funding | the current interval's premium samples |
| Gate | scenario values, rate limit windows, account states; the verdict of an input in flight must be empty |

The router's maps of listed leaf symbols, expiry dates, option STP modes
and live leaves are not encoded: restoring the slots lists every spec
again in id order, and releases the released ones, which rebuilds the
maps and the option leaf hierarchy as the run built them.

## 2. Format

A framed file in the tape framing (`xynthex_tape::frame`: length, kind,
payload, CRC32C), every body `xenc/1`. Maps and sets encode as strictly
increasing sequences, which the decoder checks, so a state has exactly one
encoding.

| Kind | Frame |
|---|---|
| `0x0C01` | header: schema (`u16`, first), world id, segment, `t_end`, `applied`, parent hash, input and output hash, core fingerprint |
| `0x0C10` | venue scalars |
| `0x0C11` | grid state |
| `0x0C12` | sessions |
| `0x0C13` | triggers |
| `0x0C14` | order table and counters |
| `0x0C15` | router slots |
| `0x0C16` | one live book with resting orders (repeated, in instrument order) |
| `0x0C17` | ledger |
| `0x0C18` | reference engine |
| `0x0C19` | funding engine |
| `0x0C1A` | gate |
| `0x0C7E` | continuation of the section before it (`CHUNK` = 4 MiB); canonical split only |
| `0x0C7F` | trailer: BLAKE3 of every byte before it (the checkpoint hash) |

`state_digest(venue)` is BLAKE3 of the component frames only, without the
header, so it identifies a state independently of the segment that wrote
it. A section longer than `CHUNK` (4 MiB, under the tape's 16 MiB frame
limit) is split into `CHUNK`-byte frames (`0x0C7E` for continuations, the
last shorter and non-empty); any other split is refused so every state
still has one file.

**Schema.** `CHECKPOINT_SCHEMA` is 4 and append only. Schema 2
(`SCHEMA_ORDER_FLAGS`, issue #20) appends to the order table section
(`0x0C14`) the map from `OrderId` to `OrderFlags` of the live orders
that carry a flag (post only, reduce only); the map is never empty and
names only live orders. A state with no flagged order is still written
as schema 1, byte for byte as before, so every schema 1 fixture and
every recorded run without flags keeps its hash. Schema 3
(`SCHEMA_HEDGE`, ADR 0028) appends to the ledger's section the accounts
in hedge mode and their legs; it is written only when there is such an
account, and a reader refuses legs that do not add up to the net
position. Schema 4 (`SCHEMA_BANKRUPT`, ADR 0014 section 5.1) appends to the
venue's section how long each account with positions has had a shortfall, and
has the other sections as schema 3 does, with no hedged account if there is
none; it is written only when an account is timed. A venue without
`liq.bankrupt_wait` refuses it, and one with it reads an older schema as no
account timed. A build before it refuses schema 4 by its number. A reader
takes the four schemas. It reads the
schema first, refuses one it does not know, and passes `(schema,
header_bytes, sections)` to `checkpoint::migrate` so future schemas can
migrate header fields as well as sections (identity for schema 1). The
golden fixtures of schema 1 are `checkpoint-v1.xc`,
`checkpoint-v1-grid.xc` (rolls and settlements) and `checkpoint-v1-rich.xc`
(sessions, triggers, earmarks, liquidations, out-of-order client ids) in
`crates/xynthex-core/tests/fixtures/`; that of schema 3 is
`checkpoint-v3-hedge.xc`. Every later schema adds its own
fixtures and keeps decoding the old ones.

## 3. Books in priority order (the spike)

The question of the design: where does queue priority live, and can it be
exported? Both backends hold a level as a `pricelevel` `OrderQueue`: a
map of orders and an index from an insertion sequence to the order id;
matching consumes the index in ascending sequence. A same price size down
(`UpdateQuantity`, orderbook-rs #203) updates the order in place and
keeps its sequence; a size up or a price change is a cancel and a new
order, with a new sequence. The option leaves of `option-chain-orderbook`
0.15 wrap the same `orderbook_rs::OrderBook`, reached through `inner()`.

`OrderBook::create_snapshot` builds each level's snapshot with
`PriceLevel::snapshot_by_insertion_seq` (pricelevel 0.10.2), which lists
the orders in that sequence: the order matching would consume them. So
the export needs no core side priority stamp, and not
`OrderEntry.t_submit` (which a size down does not change and a size up
does): `Book::queue` reads the snapshot, bids from the best price down,
asks from the best price up, each level front to back.

The upstream restore (`restore_from_snapshot_package`) is not used: it
also installs level statistics and the engine's own state, which the core
does not read, and it is a second way into the book. A restore adds the
orders to empty books, in priority order, through the same call that
admitted them (`Book::add`, with the original `OrderId` as
`Id::Sequential`): each lands at the back of its level, so each level's
queue is the original's. They cannot trade (the book was not crossed).
Engine sequence numbers and trade UUIDs start afresh; neither leaves the
router.

## 4. Restore

`Venue::restore(self, &Checkpoint)` takes a venue freshly built from the
run's configuration (nothing applied, nothing listed) and installs every
section over it, then rebuilds the books and checks the invariants: every
resting order matches its live order (instrument, side, limit, open
quantity), every live order rests exactly once, `STPMode::None` is refused,
book frames are non-empty and strictly ordered by instrument, every
instrument named by positions, ledger specs, triggers, marks and the
reference engine is listed with matching specs, no trade is applied beyond
`last_trade_id`, `header.applied == Scalars.applied`, every account in
liquidation or earmarks is known, the session table is consistent, `UsedIds`
is canonical, and the ledger sums to zero. Positions and orders
are written through the journaled maps, so the incremental records
rebuild from scratch at their first sync. `restore_venue(cfg, &Checkpoint)`
in `xynthex-scenarios` builds the fresh venue from an R-FULL configuration
and sets the book clock to `t_end` before restoring.

A checkpoint is taken only at an instant boundary: `Venue::checkpoint`
refuses while accounts found due at 2.8 wait for their 2.9, so a cut
between the two is impossible by construction.

## 5. Bounded tables

| Table | Change |
|---|---|
| `Ledger.applied` | Replaced by a watermark (the highest trade id applied) and the current input's fills. Trade ids increase, so a fill at or below the watermark that is not one of the current input's is refused (`LedgerError::StaleFill`); a repeat of a current fill is still a no-op and a conflicting one still an error. No output changes. |
| `Ledger.journal` | Holds the entries since the ledger was built or restored, or since `Ledger::take_journal`; hosts track entries via `journal_end` and `journal_from` so draining with `take_journal` never shifts cursors, and the checkpoint carries none (the output stream does). |
| `OrderTable.cl_ord_ids` | Per owner, compacted: a dense prefix `1..=n` with the ids freed for a trigger's child, plus the ids outside it (`extra`). In-process agents and liquidation counters allocate densely (measured at 58 entries for 58 owners on 1,200 s R-FULL); permanent holes from refused triggers, lockstep ids or sparse external ids stay in `extra`. A closed session's client ids and `Gate.recent` rate-limit window are dropped (`forget_session` / `forget_owner`): it can send no command again (`SessionNotOpen` is checked first), so none could be judged a duplicate. (`Sessions.entries` compaction to a counter plus open sessions stays an open item for M7/M8.) |

The design proposed a watermark per agent for the client ids, a rule
change that would reject an earlier id arriving after a later one. Agents
with a drawn inbound latency do send ids out of order, so that rule would
have changed outputs. The compaction keeps the exact set semantics
instead (a unit test compares it with the plain set over 20,000 random
uses and releases): no duplicate is judged differently, and every
existing golden keeps its hashes.

## 6. Verification

- Split anywhere (`crates/xynthex-scenarios/tests/checkpoint.rs`): a
  recorded run is replayed with 50 cuts at instants drawn from the run;
  at each, the checkpoint is written, read back from its bytes and
  restored over a fresh venue, which takes over. The real proof is that
  the output hash equals the uninterrupted run's and the end-state
  digest matches (`state_digest` immediately after restore confirms the
  codec round-trip). In the debug test run on a 10 s R-FULL; in
  `make gate` on a seeded R-FULL of 1,200 s and on the five library
  scenarios.
- Books on both backends (`crates/xynthex-core/tests/venue.rs`): queues
  on a perpetual and an option leaf with a size down in place and a size
  up to the back are restored in the same order, and the same sweep fills
  the same makers in the same order on both venues (bids and asks).
- Bytes on every platform: the golden fixtures and the pinned hash of a
  seeded R-FULL checkpoint are checked by both CI jobs (x86_64 Linux and
  aarch64 macOS).
- **Acceptance measurements (x86_64 Linux, release, 1,200 s R-FULL):**
  end checkpoint `2,693,128` bytes (`1,246` live orders; largest mid-run
  cut `2,691,832` bytes), encode `6.95 ms`, decode and restore `19.76 ms`
  (`26.71 ms` combined, vs. `1 s` budget); client id table `58` entries
  for `58` owners. Per-section sizes (`bytes`): `0x0c10=13633`,
  `0x0c11=671`, `0x0c12=12`, `0x0c13=0`, `0x0c14=103472`,
  `0x0c15=118565`, `0x0c16x647=57508`, `0x0c17=2370979`, `0x0c18=20826`,
  `0x0c19=335`, `0x0c1a=366`.
